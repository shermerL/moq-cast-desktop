//! Local media health grading, debouncing, and sanitized export models.
//!
//! All verdicts rest strictly on locally observed counters and connection state.
//! Missing, stale, or unattributed inputs remain [`Verdict::Unknown`] rather than
//! guessing remote or network causes.

use std::collections::VecDeque;
use std::time::Duration;

use serde_json::{Value, json};

/// Maximum number of non-overlapping windows retained for sanitized export.
pub const MAX_EXPORT_WINDOWS: usize = 60;
/// Maximum number of debounced state transitions retained for sanitized export.
pub const MAX_EXPORT_TRANSITIONS: usize = 32;

const SEVERE_TRIGGER_WINDOWS: u32 = 2;
const DEGRADED_TRIGGER_WINDOWS: u32 = 3;
const RECOVERY_HEALTHY_WINDOWS: u32 = 3;

/// Health grade ordered by severity, with [`Verdict::Unknown`] below graded values.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Verdict {
    /// Missing, stale, unattributed, or unsampled evidence.
    #[default]
    Unknown,
    /// All graded local inputs are within limits.
    Healthy,
    /// At least one graded local input reached its degraded threshold.
    Degraded,
    /// At least one graded local input reached its unhealthy threshold.
    Unhealthy,
}

impl Verdict {
    /// Stable lowercase token used in sanitized diagnostic exports.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Healthy => "healthy",
            Self::Degraded => "degraded",
            Self::Unhealthy => "unhealthy",
        }
    }
}

/// Local media session role being evaluated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    /// Local screen or window publication.
    Publisher,
    /// Local playback of a remote broadcast.
    Viewer,
}

impl Role {
    /// Stable lowercase token used in sanitized diagnostic exports.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Publisher => "publish",
            Self::Viewer => "watch",
        }
    }
}

/// Reason a health window or debouncer cleared its prior baseline and streaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Reset {
    /// A cumulative counter went down.
    Decrease,
    /// The media session, track, or transport generation changed.
    Replaced,
    /// No active subscriber or viewing demand exists.
    NoDemand,
    /// Transport attribution is missing or ambiguous.
    Unattributed,
    /// The sample or gap between windows exceeded the staleness limit.
    Stale,
    /// Sampling was explicitly paused or stopped.
    SamplingStopped,
}

impl Reset {
    /// Stable lowercase token used in sanitized diagnostic exports.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Decrease => "decrease",
            Self::Replaced => "replaced",
            Self::NoDemand => "no_demand",
            Self::Unattributed => "unattributed",
            Self::Stale => "stale",
            Self::SamplingStopped => "sampling_stopped",
        }
    }
}

/// Degraded and unhealthy limits for one graded metric.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits<T> {
    /// Threshold at which the metric becomes [`Verdict::Degraded`].
    pub degraded: T,
    /// Threshold at which the metric becomes [`Verdict::Unhealthy`].
    pub unhealthy: T,
}

/// Grading limits for the reporting transport connection.
#[derive(Clone, Debug, PartialEq)]
pub struct TransportThresholds {
    /// Smoothed round-trip time.
    pub rtt: Limits<Duration>,
    /// Transport bytes lost per byte sent on the reporting uplink (publisher only).
    pub loss: Limits<f64>,
    /// Estimated send rate divided by connection send bitrate (publisher only; lower is worse).
    pub headroom: Limits<f64>,
}

/// Grading limits for publisher renditions.
#[derive(Clone, Debug, PartialEq)]
pub struct PublisherThresholds {
    /// Frames skipped before sending as a share of sent plus skipped frames.
    pub skipped: Limits<f64>,
}

/// Grading limits for viewer renditions.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewerThresholds {
    /// Late frames discarded as a share of received/decoded frames.
    pub late: Limits<f64>,
    /// Decode errors as a share of received/decoded frames.
    pub errors: Limits<f64>,
    /// Share of the window spent stalled.
    pub stalled: Limits<f64>,
}

/// Thresholds aligned with the pinned MoQ media health grading contract.
#[derive(Clone, Debug, PartialEq)]
pub struct Thresholds {
    /// Samples older than this duration grade [`Verdict::Unknown`] and reset streaks.
    pub stale: Duration,
    /// Transport grading limits.
    pub transport: TransportThresholds,
    /// Publisher rendition grading limits.
    pub publisher: PublisherThresholds,
    /// Viewer rendition grading limits.
    pub viewer: ViewerThresholds,
}

impl Default for Thresholds {
    fn default() -> Self {
        let share = Limits {
            degraded: 0.01,
            unhealthy: 0.05,
        };
        Self {
            stale: Duration::from_secs(5),
            transport: TransportThresholds {
                rtt: Limits {
                    degraded: Duration::from_millis(300),
                    unhealthy: Duration::from_millis(800),
                },
                loss: Limits {
                    degraded: 0.02,
                    unhealthy: 0.10,
                },
                headroom: Limits {
                    degraded: 1.5,
                    unhealthy: 1.0,
                },
            },
            publisher: PublisherThresholds { skipped: share },
            viewer: ViewerThresholds {
                late: share,
                errors: share,
                stalled: share,
            },
        }
    }
}

/// Individual graded evidence input.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Input {
    /// Connection round-trip time in milliseconds.
    Rtt,
    /// Connection uplink loss ratio (publisher only).
    Loss,
    /// Connection headroom multiplier (publisher only; lower is worse).
    Headroom,
    /// Publisher frames skipped ratio.
    Skipped,
    /// Viewer late frames ratio.
    Late,
    /// Viewer decode error ratio.
    Errors,
    /// Viewer playout stalled share.
    Stalled,
}

impl Input {
    /// Stable lowercase token used in sanitized diagnostic exports.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rtt => "rtt",
            Self::Loss => "loss",
            Self::Headroom => "headroom",
            Self::Skipped => "skipped",
            Self::Late => "late",
            Self::Errors => "errors",
            Self::Stalled => "stalled",
        }
    }
}

/// Graded measurement for one [`Input`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Evidence {
    /// Metric identifier.
    pub input: Input,
    /// Measured value in the input's unit, or `None` when unavailable.
    pub value: Option<f64>,
    /// Grade assigned to this measurement.
    pub verdict: Verdict,
}

/// Whether transport counters can be attributed to one specific connection epoch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TransportAttribution {
    /// Transport cannot be attributed to a single media link (for example multi-peer or inbound).
    #[default]
    Unattributed,
    /// Transport belongs to one dedicated connection session epoch.
    Attributable {
        /// Monotonic connection epoch identifier; changes reset counter baselines.
        session_id: u64,
    },
}

/// Point-in-time local transport measurements from a connection monitor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TransportSnapshot {
    /// Attribution state of this transport snapshot.
    pub attribution: TransportAttribution,
    /// Latest smoothed round-trip time.
    pub rtt: Option<Duration>,
    /// Local congestion controller send estimate in bits per second.
    pub send_rate_bps: Option<u64>,
    /// Cumulative bytes sent on this connection.
    pub sent_bytes: Option<u64>,
    /// Cumulative bytes lost on this connection's uplink.
    pub lost_bytes: Option<u64>,
    /// Cumulative packets lost on this connection's uplink.
    pub lost_packets: Option<u64>,
    /// Cumulative receive streams evicted due to receive-window exhaustion.
    pub streams_evicted: Option<u64>,
    /// Cumulative sender flow-control credit stall episodes.
    pub credit_stalls: Option<u64>,
    /// Cumulative sender time spent blocked on flow-control credit.
    pub credit_stalled: Option<Duration>,
    /// Age of the underlying transport stats sample when read.
    pub sample_age: Option<Duration>,
}

/// Whether local rendering evidence is currently observable by the viewer UI.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RenderEvidence {
    /// No rendering loop is reporting visibility (for example headless or unattached).
    #[default]
    Unavailable,
    /// The watch surface is hidden, navigated away, minimized, or occluded.
    Background,
    /// The watch surface is actively visible in the foreground.
    Available,
}

impl RenderEvidence {
    /// Stable lowercase token used in sanitized diagnostic exports.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unavailable => "unavailable",
            Self::Background => "background",
            Self::Available => "available",
        }
    }
}

/// Concrete local anomaly signal observed in a window without speculative blame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AnomalySignal {
    /// Transport RTT exceeded the degraded or unhealthy limit.
    HighRtt,
    /// Publisher uplink byte loss exceeded the limit.
    UplinkLoss,
    /// Publisher connection headroom fell below the limit (distinct from stutter).
    LowHeadroom,
    /// Sender hit connection-level flow-control credit stalls.
    CreditStall,
    /// Viewer evicted receive streams due to receive-window pressure.
    StreamsEvicted,
    /// Publisher capture/encoder skipped frames before sending.
    EncoderSkipped,
    /// Publisher reported explicit encoding time overload.
    EncoderOverloaded,
    /// Viewer observed a video stream gap discontinuity.
    VideoGap,
    /// Viewer observed an audio stream gap discontinuity.
    AudioGap,
    /// Viewer audio output sink experienced an underrun.
    AudioUnderrun,
    /// Viewer encountered video or audio decode errors.
    DecodeError,
    /// Viewer discarded late frames during foreground rendering.
    LateFrames,
    /// Viewer experienced playout stalling during foreground rendering.
    PlayoutStall,
    /// Viewer received video payload bytes without producing decoded frames.
    VideoPayloadWithoutDecode,
    /// Viewer decoded video frames without the foreground UI accepting any frame.
    VideoDecodedWithoutUi,
}

impl AnomalySignal {
    /// Stable allowlisted code used in sanitized diagnostic exports.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::HighRtt => "high_rtt",
            Self::UplinkLoss => "uplink_loss",
            Self::LowHeadroom => "low_headroom",
            Self::CreditStall => "credit_stall",
            Self::StreamsEvicted => "streams_evicted",
            Self::EncoderSkipped => "encoder_skipped",
            Self::EncoderOverloaded => "encoder_overloaded",
            Self::VideoGap => "video_gap",
            Self::AudioGap => "audio_gap",
            Self::AudioUnderrun => "audio_underrun",
            Self::DecodeError => "decode_error",
            Self::LateFrames => "late_frames",
            Self::PlayoutStall => "playout_stall",
            Self::VideoPayloadWithoutDecode => "video_payload_without_decode",
            Self::VideoDecodedWithoutUi => "video_decoded_without_ui",
        }
    }
}

/// One non-overlapping publisher observation sampled on the monotonic session clock.
#[derive(Clone, Debug, Default)]
pub struct PublisherWindowInput {
    /// Start timestamp on the session monotonic clock.
    pub start: Duration,
    /// End timestamp on the session monotonic clock.
    pub end: Duration,
    /// How old this report is relative to the current evaluation instant.
    pub age: Duration,
    /// True only while the publisher is actively encoding for demand (not idle/unwatched).
    pub demand_active: bool,
    /// Internal active video track key used strictly for continuity checks; never exported.
    pub track_key: Option<String>,
    /// Cumulative video frames sent on `track_key`.
    pub frames: u64,
    /// Cumulative compressed video payload bytes sent on `track_key`.
    pub bytes: u64,
    /// Cumulative keyframes sent on `track_key`.
    pub keyframes: u64,
    /// Cumulative source frames skipped before sending on `track_key`.
    pub skipped: u64,
    /// Latest encoder target bitrate in bits per second, if reported.
    pub target_bitrate_bps: Option<u64>,
    /// Allocator grant bitrate in bits per second, if attached.
    pub grant_bps: Option<u64>,
    /// Cumulative local video encoder load counters sampled from the active publisher.
    pub encode_stats: Option<EncodeLoadSample>,
    /// Explicit local encoder timing overload signal, when measured directly.
    pub encode_time_overloaded: bool,
    /// Configured landscape resolution limit, if any.
    pub send_limit: Option<(u32, u32)>,
    /// Actual encoded output dimensions, if observed.
    pub published_size: Option<(u32, u32)>,
    /// Local connection transport snapshot (attributable on Relay, unattributed on Nearby).
    pub transport: TransportSnapshot,
}

/// Cumulative local video encoder load measurements sampled from the active publisher.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EncodeLoadSample {
    /// Cumulative frames completed by the local video encoder.
    pub encoded_frames: u64,
    /// Cumulative capture-loop frames missed while the local encoder was busy.
    /// Excludes frames replaced inside the capture source before the capture loop read them.
    pub encoder_missed_frames: u64,
    /// Cumulative wall time spent inside local encoding, in microseconds.
    pub encode_busy_us: u64,
}

/// One non-overlapping viewer observation emitted by a 1-second playback stats window.
#[derive(Clone, Debug, Default)]
pub struct ViewerWindowInput {
    /// Start timestamp on the session monotonic clock.
    pub start: Duration,
    /// End timestamp on the session monotonic clock.
    pub end: Duration,
    /// How old this report is relative to the current evaluation instant.
    pub age: Duration,
    /// True while viewing and sampling remain active.
    pub demand_active: bool,
    /// Whether this window suffered a clock jump, missed ticks, or suspend interruption.
    pub interrupted: bool,
    /// Active video decoder generation, if any.
    pub video_generation: Option<u64>,
    /// Active audio reader generation, if any.
    pub audio_generation: Option<u64>,
    /// Measured received video payload bitrate in decimal Mbps, if continuous.
    pub video_mbps: Option<f64>,
    /// Measured received audio payload bitrate in decimal Mbps, if continuous.
    pub audio_mbps: Option<f64>,
    /// Measured video decode output rate in frames per second, if continuous.
    pub decoded_fps: Option<f64>,
    /// Measured unique foreground UI frame acceptance rate in frames per second, if continuous.
    pub ui_fps: Option<f64>,
    /// Decoded video frames counted inside this window, if continuous.
    pub video_decoded_delta: Option<u64>,
    /// Unique UI video frames accepted inside this window, if continuous.
    pub video_ui_delta: Option<u64>,
    /// Video stream `Read::Gap` events observed inside this window.
    pub video_gaps_delta: u64,
    /// Cumulative video stream `Read::Gap` events in this watch session.
    pub video_gaps_total: u64,
    /// Late video frames dropped by the scheduler inside this window, if observed.
    pub video_late_delta: Option<u64>,
    /// Video decode errors observed inside this window.
    pub video_errors_delta: u64,
    /// Measured video playout stall duration inside this window, if observed.
    pub video_stalled_delta: Option<Duration>,
    /// Audio stream `Read::Gap` events observed inside this window.
    pub audio_gaps_delta: u64,
    /// Cumulative audio stream `Read::Gap` events in this watch session.
    pub audio_gaps_total: u64,
    /// Audio packets read inside this window, if observed.
    pub audio_frames_delta: Option<u64>,
    /// Audio decode errors observed inside this window.
    pub audio_errors_delta: u64,
    /// Audio output sink underruns observed inside this window.
    pub audio_underruns_delta: u64,
    /// Cumulative audio output sink underruns in this watch session.
    pub audio_underruns_total: u64,
    /// Whether foreground rendering evidence is currently observable.
    pub render_evidence: RenderEvidence,
    /// Local connection transport snapshot (attributable on Relay, unattributed on Nearby).
    pub transport: TransportSnapshot,
}

/// Graded transport layer summary for one window.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ConnectionSummary {
    /// Whether transport counters were attributable to one dedicated link.
    pub attributed: bool,
    /// Whether the transport snapshot was stale.
    pub stale: bool,
    /// Worst graded transport verdict, or [`Verdict::Unknown`].
    pub verdict: Verdict,
    /// Smoothed RTT in milliseconds, if known.
    pub rtt_ms: Option<f64>,
    /// RTT verdict.
    pub rtt_verdict: Verdict,
    /// Publisher uplink byte loss ratio, if graded (always `None` for viewers).
    pub loss_ratio: Option<f64>,
    /// Publisher uplink loss verdict (always [`Verdict::Unknown`] for viewers).
    pub loss_verdict: Verdict,
    /// Publisher connection headroom multiplier, if graded (always `None` for viewers).
    pub headroom: Option<f64>,
    /// Publisher headroom verdict (always [`Verdict::Unknown`] for viewers).
    pub headroom_verdict: Verdict,
    /// Bytes lost in this window (publisher only when attributable).
    pub lost_bytes: Option<u64>,
    /// Packets lost in this window (publisher only when attributable).
    pub lost_packets: Option<u64>,
    /// Viewer receive streams evicted in this window.
    pub streams_evicted: Option<u64>,
    /// Sender credit stall episodes in this window.
    pub credit_stalls: Option<u64>,
    /// Sender credit stall time in milliseconds in this window.
    pub credit_stalled_ms: Option<u64>,
}

/// Graded gaps, drops, and decode/encode pacing summary for one window.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MediaSummary {
    /// Gaps and drops layer verdict.
    pub gaps_verdict: Verdict,
    /// Decode or encode pacing layer verdict.
    pub codec_verdict: Verdict,
    /// Presentation/render pacing layer verdict (viewer only).
    pub render_verdict: Verdict,
    /// Frames sent (publisher) or decoded (viewer) in this window.
    pub frames: Option<u64>,
    /// Compressed payload bytes in this window (publisher).
    pub bytes: Option<u64>,
    /// Measured media bitrate in bits per second (publisher).
    pub bitrate_bps: Option<u64>,
    /// Latest target encoder bitrate in bits per second (publisher).
    pub target_bitrate_bps: Option<u64>,
    /// Allocator grant in bits per second (publisher).
    pub grant_bps: Option<u64>,
    /// Skipped frames in this window (publisher).
    pub skipped_frames: Option<u64>,
    /// Publisher skipped frames share.
    pub skipped_ratio: Option<f64>,
    /// Publisher skipped frames verdict.
    pub skipped_verdict: Verdict,
    /// Viewer video gaps in this window.
    pub video_gaps: u64,
    /// Viewer cumulative video gaps in this session.
    pub video_gaps_total: u64,
    /// Viewer audio gaps in this window.
    pub audio_gaps: u64,
    /// Viewer cumulative audio gaps in this session.
    pub audio_gaps_total: u64,
    /// Viewer audio sink underruns in this window.
    pub audio_underruns: u64,
    /// Viewer cumulative audio sink underruns in this session.
    pub audio_underruns_total: u64,
    /// Viewer decode errors in this window.
    pub decode_errors: u64,
    /// Viewer decode error ratio.
    pub error_ratio: Option<f64>,
    /// Viewer decode error verdict.
    pub error_verdict: Verdict,
    /// Viewer late frames dropped in this window (always `None` without foreground render evidence).
    pub late_frames: Option<u64>,
    /// Viewer late frames ratio (always `None` without foreground render evidence).
    pub late_ratio: Option<f64>,
    /// Viewer late frames verdict (always [`Verdict::Unknown`] without render evidence).
    pub late_verdict: Verdict,
    /// Viewer stalled share (always `None` without foreground render evidence).
    pub stalled_ratio: Option<f64>,
    /// Viewer stalled verdict (always [`Verdict::Unknown`] without render evidence).
    pub stalled_verdict: Verdict,
    /// Viewer decoded output rate in frames per second.
    pub decoded_fps: Option<f64>,
    /// Viewer unique UI frame acceptance rate in frames per second.
    pub ui_fps: Option<f64>,
    /// Viewer received video payload rate in decimal Mbps.
    pub video_mbps: Option<f64>,
    /// Viewer received audio payload rate in decimal Mbps.
    pub audio_mbps: Option<f64>,
    /// Viewer rendering observation state.
    pub render_evidence: RenderEvidence,
    /// True when the window represents a static screen with no frame demand.
    pub static_content: bool,
}

/// One graded non-overlapping health window.
#[derive(Clone, Debug, PartialEq)]
pub struct HealthWindow {
    /// Anonymous monotonically increasing sequence number within the session.
    pub seq: u64,
    /// Session role.
    pub role: Role,
    /// Window duration in milliseconds.
    pub interval_ms: u64,
    /// Raw window verdict before debouncing.
    pub verdict: Verdict,
    /// Whether the report itself was stale.
    pub stale: bool,
    /// Reset reason if baselines or streaks were cleared.
    pub reset: Option<Reset>,
    /// Connection and headroom layer summary.
    pub transport: ConnectionSummary,
    /// Gaps, drops, decode/encode, and render pacing summary.
    pub media: MediaSummary,
    /// Concrete allowlisted anomaly signals observed in this window.
    pub signals: Vec<AnomalySignal>,
}

impl HealthWindow {
    /// Serialize this window into a sanitized JSON value without private labels.
    pub fn to_json(&self) -> Value {
        let signals: Vec<&'static str> = self.signals.iter().map(|s| s.as_str()).collect();
        json!({
            "seq": self.seq,
            "role": self.role.as_str(),
            "interval_ms": self.interval_ms,
            "verdict": self.verdict.as_str(),
            "stale": self.stale,
            "reset": self.reset.map(Reset::as_str),
            "transport": {
                "attributed": self.transport.attributed,
                "stale": self.transport.stale,
                "verdict": self.transport.verdict.as_str(),
                "rtt_ms": self.transport.rtt_ms,
                "rtt_verdict": self.transport.rtt_verdict.as_str(),
                "loss_ratio": self.transport.loss_ratio,
                "loss_verdict": self.transport.loss_verdict.as_str(),
                "headroom": self.transport.headroom,
                "headroom_verdict": self.transport.headroom_verdict.as_str(),
                "lost_bytes": self.transport.lost_bytes,
                "lost_packets": self.transport.lost_packets,
                "streams_evicted": self.transport.streams_evicted,
                "credit_stalls": self.transport.credit_stalls,
                "credit_stalled_ms": self.transport.credit_stalled_ms,
            },
            "media": {
                "gaps_verdict": self.media.gaps_verdict.as_str(),
                "codec_verdict": self.media.codec_verdict.as_str(),
                "render_verdict": self.media.render_verdict.as_str(),
                "frames": self.media.frames,
                "bytes": self.media.bytes,
                "bitrate_bps": self.media.bitrate_bps,
                "target_bitrate_bps": self.media.target_bitrate_bps,
                "grant_bps": self.media.grant_bps,
                "skipped_frames": self.media.skipped_frames,
                "skipped_ratio": self.media.skipped_ratio,
                "skipped_verdict": self.media.skipped_verdict.as_str(),
                "video_gaps": self.media.video_gaps,
                "video_gaps_total": self.media.video_gaps_total,
                "audio_gaps": self.media.audio_gaps,
                "audio_gaps_total": self.media.audio_gaps_total,
                "audio_underruns": self.media.audio_underruns,
                "audio_underruns_total": self.media.audio_underruns_total,
                "decode_errors": self.media.decode_errors,
                "error_ratio": self.media.error_ratio,
                "error_verdict": self.media.error_verdict.as_str(),
                "late_ratio": self.media.late_ratio,
                "late_verdict": self.media.late_verdict.as_str(),
                "stalled_ratio": self.media.stalled_ratio,
                "stalled_verdict": self.media.stalled_verdict.as_str(),
                "decoded_fps": self.media.decoded_fps,
                "ui_fps": self.media.ui_fps,
                "video_mbps": self.media.video_mbps,
                "audio_mbps": self.media.audio_mbps,
                "render_evidence": self.media.render_evidence.as_str(),
                "static_content": self.media.static_content,
            },
            "signals": signals,
        })
    }
}

/// One recorded debounced health state transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Transition {
    /// Anonymous sequence number of the transition within this session.
    pub seq: u64,
    /// Previous debounced verdict.
    pub from: Verdict,
    /// New debounced verdict.
    pub to: Verdict,
    /// Fixed allowlisted transition reason code.
    pub reason: &'static str,
}

impl Transition {
    /// Serialize this transition into a sanitized JSON object.
    pub fn to_json(self) -> Value {
        json!({
            "seq": self.seq,
            "from": self.from.as_str(),
            "to": self.to.as_str(),
            "reason": self.reason,
        })
    }
}

/// Snapshot consumed by developer details UI and ordinary-mode overload advice.
#[derive(Clone, Debug, PartialEq)]
pub struct HealthView {
    /// Session role.
    pub role: Role,
    /// Whether active demand/sampling is currently running.
    pub active: bool,
    /// Debounced health verdict (2 severe or 3 degraded to trigger, 3 healthy to recover).
    pub debounced: Verdict,
    /// Confirmed local encoder overload requiring a gentle next-share 720p suggestion.
    ///
    /// Always `false` for viewers, when transport credit stalls are present, when inactive,
    /// or when the configured limit or encoded resolution is already at or below 720p.
    pub suggest_720p_next_share: bool,
    /// Latest graded non-overlapping window, if any.
    pub latest: Option<HealthWindow>,
    /// Number of debounced state transitions recorded in this session.
    pub transition_count: u64,
}

#[derive(Clone, Copy, Debug, Default)]
struct Debouncer {
    verdict: Verdict,
    unhealthy_streak: u32,
    degraded_streak: u32,
    healthy_streak: u32,
}

impl Debouncer {
    fn reset(&mut self) -> Option<(Verdict, Verdict)> {
        self.unhealthy_streak = 0;
        self.degraded_streak = 0;
        self.healthy_streak = 0;
        if self.verdict != Verdict::Unknown {
            let from = self.verdict;
            self.verdict = Verdict::Unknown;
            Some((from, Verdict::Unknown))
        } else {
            None
        }
    }

    fn update(&mut self, window: Verdict) -> Option<(Verdict, Verdict, &'static str)> {
        let from = self.verdict;
        let reason = match window {
            Verdict::Unknown => {
                self.unhealthy_streak = 0;
                self.degraded_streak = 0;
                self.healthy_streak = 0;
                self.verdict = Verdict::Unknown;
                "unknown_evidence"
            }
            Verdict::Healthy => {
                self.unhealthy_streak = 0;
                self.degraded_streak = 0;
                self.healthy_streak = self.healthy_streak.saturating_add(1);
                if self.verdict == Verdict::Unknown {
                    self.verdict = Verdict::Healthy;
                    "healthy_observed"
                } else if self.verdict >= Verdict::Degraded
                    && self.healthy_streak >= RECOVERY_HEALTHY_WINDOWS
                {
                    self.verdict = Verdict::Healthy;
                    "recovered"
                } else {
                    ""
                }
            }
            Verdict::Degraded => {
                self.unhealthy_streak = 0;
                self.healthy_streak = 0;
                self.degraded_streak = self.degraded_streak.saturating_add(1);
                if self.verdict < Verdict::Degraded
                    && self.degraded_streak >= DEGRADED_TRIGGER_WINDOWS
                {
                    self.verdict = Verdict::Degraded;
                    "degraded_confirmed"
                } else {
                    ""
                }
            }
            Verdict::Unhealthy => {
                self.healthy_streak = 0;
                self.unhealthy_streak = self.unhealthy_streak.saturating_add(1);
                self.degraded_streak = self.degraded_streak.saturating_add(1);
                if self.unhealthy_streak >= SEVERE_TRIGGER_WINDOWS {
                    self.verdict = Verdict::Unhealthy;
                    "unhealthy_confirmed"
                } else if self.verdict < Verdict::Degraded
                    && self.degraded_streak >= DEGRADED_TRIGGER_WINDOWS
                {
                    self.verdict = Verdict::Degraded;
                    "degraded_confirmed"
                } else {
                    ""
                }
            }
        };
        (self.verdict != from).then_some((from, self.verdict, reason))
    }
}

#[derive(Clone, Debug)]
struct PublisherBaseline {
    track_key: Option<String>,
    frames: u64,
    bytes: u64,
    keyframes: u64,
    skipped: u64,
    encode_stats: Option<EncodeLoadSample>,
}

/// Stateful per-session health adapter and debounce state machine.
#[derive(Clone, Debug)]
pub struct SessionTracker {
    role: Role,
    generation: u64,
    thresholds: Thresholds,
    active: bool,
    seq: u64,
    transition_seq: u64,
    last_end: Option<Duration>,
    last_video_generation: Option<u64>,
    last_audio_generation: Option<u64>,
    prev_transport: Option<TransportSnapshot>,
    prev_publisher: Option<PublisherBaseline>,
    debouncer: Debouncer,
    encoder_overload: Debouncer,
    suggest_720p_next_share: bool,
    latest: Option<HealthWindow>,
    recent_windows: VecDeque<HealthWindow>,
    transitions: VecDeque<Transition>,
}

impl SessionTracker {
    /// Create a fresh tracker scoped to one session role and generation.
    pub fn new(role: Role, generation: u64) -> Self {
        Self::with_thresholds(role, generation, Thresholds::default())
    }

    /// Create a fresh tracker with caller-supplied grading thresholds.
    pub fn with_thresholds(role: Role, generation: u64, thresholds: Thresholds) -> Self {
        Self {
            role,
            generation,
            thresholds,
            active: false,
            seq: 0,
            transition_seq: 0,
            last_end: None,
            last_video_generation: None,
            last_audio_generation: None,
            prev_transport: None,
            prev_publisher: None,
            debouncer: Debouncer::default(),
            encoder_overload: Debouncer::default(),
            suggest_720p_next_share: false,
            latest: None,
            recent_windows: VecDeque::with_capacity(MAX_EXPORT_WINDOWS),
            transitions: VecDeque::with_capacity(MAX_EXPORT_TRANSITIONS),
        }
    }

    /// Session generation owned by this tracker.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Immediately clear all baselines, consecutive streaks, and active alerts.
    pub fn reset(&mut self, reason: Reset) {
        self.active = false;
        self.last_end = None;
        self.last_video_generation = None;
        self.last_audio_generation = None;
        self.prev_transport = None;
        self.prev_publisher = None;
        self.encoder_overload.reset();
        self.suggest_720p_next_share = false;
        if let Some((from, to)) = self.debouncer.reset() {
            self.record_transition(from, to, reason.as_str());
        }
        if matches!(
            reason,
            Reset::Replaced | Reset::NoDemand | Reset::SamplingStopped | Reset::Stale
        ) {
            self.latest = None;
        }
    }

    /// Reset immediately when a newer session generation replaces the active one.
    pub fn sync_generation(&mut self, generation: u64) -> bool {
        if self.generation == generation {
            return false;
        }
        self.generation = generation;
        self.reset(Reset::Replaced);
        true
    }

    /// Evaluate one non-overlapping publisher window and update debounced state.
    ///
    /// Returns `None` if the window overlaps a previously graded window or has a zero interval.
    pub fn observe_publisher(&mut self, input: &PublisherWindowInput) -> Option<HealthWindow> {
        debug_assert_eq!(self.role, Role::Publisher);
        if !input.demand_active {
            self.reset(Reset::NoDemand);
            return None;
        }
        if input.age > self.thresholds.stale {
            let window = self.stale_window(input.start, input.end);
            self.reset(Reset::Stale);
            self.push_window(window.clone());
            return Some(window);
        }
        let interval = input.end.checked_sub(input.start)?;
        if interval.is_zero() {
            return None;
        }
        if let Some(last_end) = self.last_end {
            if input.start < last_end {
                // Reject overlapping windows so an isolated anomaly cannot count twice.
                return None;
            }
            if input.start.saturating_sub(last_end) > self.thresholds.stale {
                self.reset(Reset::Stale);
            }
        }
        self.active = true;
        self.last_end = Some(input.end);

        let mut signals = Vec::new();
        let mut reset = None;

        let (transport, transport_reset) = grade_transport(
            Role::Publisher,
            self.prev_transport.as_ref(),
            &input.transport,
            interval,
            input.age,
            &self.thresholds,
            &mut signals,
        );
        self.prev_transport = match input.transport.attribution {
            TransportAttribution::Attributable { .. } => Some(input.transport),
            TransportAttribution::Unattributed => None,
        };
        if transport_reset.is_some() {
            reset = transport_reset;
        }

        let current_pub = PublisherBaseline {
            track_key: input.track_key.clone(),
            frames: input.frames,
            bytes: input.bytes,
            keyframes: input.keyframes,
            skipped: input.skipped,
            encode_stats: input.encode_stats,
        };
        let (media, media_reset, overload_verdict) = grade_publisher_media(
            self.prev_publisher.as_ref(),
            &current_pub,
            interval,
            input,
            &transport,
            &self.thresholds,
            &mut signals,
        );
        self.prev_publisher = Some(current_pub);
        if reset.is_none() {
            reset = media_reset;
        }

        dedup_signals(&mut signals);
        let verdict = transport
            .verdict
            .max(media.gaps_verdict)
            .max(media.codec_verdict);

        if let Some((from, to, reason)) = self.debouncer.update(verdict) {
            self.record_transition(from, to, reason);
        }
        let _ = self.encoder_overload.update(overload_verdict);
        self.suggest_720p_next_share = self.encoder_overload.verdict >= Verdict::Degraded
            && is_above_720p(input.send_limit, input.published_size);

        let window = HealthWindow {
            seq: self.next_seq(),
            role: Role::Publisher,
            interval_ms: duration_ms(interval),
            verdict,
            stale: false,
            reset,
            transport,
            media,
            signals,
        };
        self.push_window(window.clone());
        Some(window)
    }

    /// Evaluate one non-overlapping viewer window and update debounced state.
    ///
    /// Returns `None` if the window overlaps a previously graded window or has a zero interval.
    pub fn observe_viewer(&mut self, input: &ViewerWindowInput) -> Option<HealthWindow> {
        debug_assert_eq!(self.role, Role::Viewer);
        if !input.demand_active {
            self.reset(Reset::NoDemand);
            return None;
        }
        if input.age > self.thresholds.stale {
            let window = self.stale_window(input.start, input.end);
            self.reset(Reset::Stale);
            self.push_window(window.clone());
            return Some(window);
        }
        let interval = input.end.checked_sub(input.start)?;
        if interval.is_zero() {
            return None;
        }
        if let Some(last_end) = self.last_end {
            if input.start < last_end {
                return None;
            }
            if input.start.saturating_sub(last_end) > self.thresholds.stale {
                self.reset(Reset::Stale);
            }
        }
        if input.interrupted {
            self.reset(Reset::Stale);
            self.last_end = Some(input.end);
            let window = HealthWindow {
                seq: self.next_seq(),
                role: Role::Viewer,
                interval_ms: duration_ms(interval),
                verdict: Verdict::Unknown,
                stale: true,
                reset: Some(Reset::Stale),
                transport: ConnectionSummary::default(),
                media: MediaSummary {
                    video_gaps_total: input.video_gaps_total,
                    audio_gaps_total: input.audio_gaps_total,
                    audio_underruns_total: input.audio_underruns_total,
                    render_evidence: input.render_evidence,
                    ..MediaSummary::default()
                },
                signals: Vec::new(),
            };
            self.push_window(window.clone());
            return Some(window);
        }

        let track_replaced = self
            .last_video_generation
            .is_some_and(|prev| input.video_generation != Some(prev))
            || self
                .last_audio_generation
                .is_some_and(|prev| input.audio_generation != Some(prev));
        if track_replaced {
            self.reset(Reset::Replaced);
        }

        self.active = true;
        self.last_end = Some(input.end);
        self.last_video_generation = input.video_generation;
        self.last_audio_generation = input.audio_generation;

        let mut signals = Vec::new();
        let (transport, transport_reset) = grade_transport(
            Role::Viewer,
            self.prev_transport.as_ref(),
            &input.transport,
            interval,
            input.age,
            &self.thresholds,
            &mut signals,
        );
        self.prev_transport = match input.transport.attribution {
            TransportAttribution::Attributable { .. } => Some(input.transport),
            TransportAttribution::Unattributed => None,
        };

        let media = grade_viewer_media(input, interval, &self.thresholds, &mut signals);
        dedup_signals(&mut signals);

        let verdict = transport
            .verdict
            .max(media.gaps_verdict)
            .max(media.codec_verdict)
            .max(media.render_verdict);

        if let Some((from, to, reason)) = self.debouncer.update(verdict) {
            self.record_transition(from, to, reason);
        }
        self.suggest_720p_next_share = false;

        let reset = if track_replaced {
            Some(Reset::Replaced)
        } else {
            transport_reset
        };

        let window = HealthWindow {
            seq: self.next_seq(),
            role: Role::Viewer,
            interval_ms: duration_ms(interval),
            verdict,
            stale: false,
            reset,
            transport,
            media,
            signals,
        };
        self.push_window(window.clone());
        Some(window)
    }

    /// Return the current display view for UI layers.
    pub fn view(&self) -> HealthView {
        HealthView {
            role: self.role,
            active: self.active,
            debounced: self.debouncer.verdict,
            suggest_720p_next_share: self.suggest_720p_next_share,
            latest: self.latest.clone(),
            transition_count: self.transition_seq,
        }
    }

    /// Return the bounded recent windows retained for sanitized export.
    pub fn recent_windows(&self) -> &VecDeque<HealthWindow> {
        &self.recent_windows
    }

    /// Return the bounded state transitions retained for sanitized export.
    pub fn transitions(&self) -> &VecDeque<Transition> {
        &self.transitions
    }

    /// Serialize bounded recent health windows and state transitions with zero private strings.
    pub fn export_json(&self) -> Value {
        let windows: Vec<Value> = self
            .recent_windows
            .iter()
            .map(HealthWindow::to_json)
            .collect();
        let transitions: Vec<Value> = self
            .transitions
            .iter()
            .copied()
            .map(Transition::to_json)
            .collect();
        json!({
            "schema_version": 1,
            "role": self.role.as_str(),
            "active": self.active,
            "debounced_verdict": self.debouncer.verdict.as_str(),
            "suggest_720p_next_share": self.suggest_720p_next_share,
            "window_count": self.seq,
            "transition_count": self.transition_seq,
            "recent_windows": windows,
            "transitions": transitions,
        })
    }

    fn next_seq(&mut self) -> u64 {
        self.seq = self.seq.saturating_add(1);
        self.seq
    }

    fn stale_window(&mut self, start: Duration, end: Duration) -> HealthWindow {
        HealthWindow {
            seq: self.next_seq(),
            role: self.role,
            interval_ms: duration_ms(end.saturating_sub(start)),
            verdict: Verdict::Unknown,
            stale: true,
            reset: Some(Reset::Stale),
            transport: ConnectionSummary {
                stale: true,
                ..ConnectionSummary::default()
            },
            media: MediaSummary::default(),
            signals: Vec::new(),
        }
    }

    fn push_window(&mut self, window: HealthWindow) {
        self.latest = Some(window.clone());
        if self.recent_windows.len() == MAX_EXPORT_WINDOWS {
            self.recent_windows.pop_front();
        }
        self.recent_windows.push_back(window);
    }

    fn record_transition(&mut self, from: Verdict, to: Verdict, reason: &'static str) {
        self.transition_seq = self.transition_seq.saturating_add(1);
        if self.transitions.len() == MAX_EXPORT_TRANSITIONS {
            self.transitions.pop_front();
        }
        self.transitions.push_back(Transition {
            seq: self.transition_seq,
            from,
            to,
            reason,
        });
    }
}

/// Returns true only when the active sharing limit and encoded size exceed 720p.
pub fn is_above_720p(send_limit: Option<(u32, u32)>, published_size: Option<(u32, u32)>) -> bool {
    let fits_720p = |(w, h): (u32, u32)| w.max(h) <= 1280 && w.min(h) <= 720;
    if let Some(limit) = send_limit
        && fits_720p(limit)
    {
        return false;
    }
    if let Some(actual) = published_size {
        return !fits_720p(actual);
    }
    send_limit.is_some_and(|limit| !fits_720p(limit))
}

fn grade_transport(
    role: Role,
    previous: Option<&TransportSnapshot>,
    current: &TransportSnapshot,
    interval: Duration,
    report_age: Duration,
    thresholds: &Thresholds,
    signals: &mut Vec<AnomalySignal>,
) -> (ConnectionSummary, Option<Reset>) {
    let TransportAttribution::Attributable { session_id } = current.attribution else {
        return (
            ConnectionSummary {
                attributed: false,
                ..ConnectionSummary::default()
            },
            None,
        );
    };

    let (previous, reset) = match previous {
        None => (None, None),
        Some(prev) if prev.attribution != TransportAttribution::Attributable { session_id } => {
            (None, Some(Reset::Replaced))
        }
        Some(prev) if transport_decreased(prev, current) => (None, Some(Reset::Decrease)),
        Some(prev) => (Some(prev), None),
    };

    let fresh_previous =
        previous.filter(|prev| prev.sample_age.is_none_or(|age| age <= thresholds.stale));
    let delta = |get: fn(&TransportSnapshot) -> Option<u64>| {
        fresh_previous.and_then(|prev| get(current)?.checked_sub(get(prev)?))
    };

    let rtt_ms = current.rtt.map(|rtt| rtt.as_nanos() as f64 / 1e6);
    let rtt_ev = above(
        Input::Rtt,
        rtt_ms,
        &Limits {
            degraded: thresholds.transport.rtt.degraded.as_nanos() as f64 / 1e6,
            unhealthy: thresholds.transport.rtt.unhealthy.as_nanos() as f64 / 1e6,
        },
    );

    let mut summary = ConnectionSummary {
        attributed: true,
        stale: current
            .sample_age
            .is_some_and(|age| age.saturating_add(report_age) > thresholds.stale),
        verdict: Verdict::Unknown,
        rtt_ms,
        rtt_verdict: rtt_ev.verdict,
        loss_ratio: None,
        loss_verdict: Verdict::Unknown,
        headroom: None,
        headroom_verdict: Verdict::Unknown,
        lost_bytes: None,
        lost_packets: None,
        streams_evicted: None,
        credit_stalls: None,
        credit_stalled_ms: None,
    };

    if role == Role::Publisher {
        let lost_bytes = delta(|t| t.lost_bytes);
        let lost_packets = delta(|t| t.lost_packets);
        let sent_bytes = delta(|t| t.sent_bytes);
        let credit_stalls = delta(|t| t.credit_stalls);
        let credit_stalled = fresh_previous.and_then(|prev| {
            current
                .credit_stalled
                .zip(prev.credit_stalled)
                .and_then(|(cur, prev)| cur.checked_sub(prev))
        });

        let loss_ratio = lost_bytes
            .zip(sent_bytes)
            .and_then(|(lost, sent)| ratio(lost, sent));
        let loss_ev = above(Input::Loss, loss_ratio, &thresholds.transport.loss);

        // Align with hang::health: adjust interval by previous and current transport sample age.
        let span = fresh_previous.and_then(|prev| {
            interval
                .saturating_add(prev.sample_age.unwrap_or_default())
                .checked_sub(current.sample_age.unwrap_or_default())
                .filter(|span| !span.is_zero())
        });
        let sent_bps = sent_bytes
            .zip(span)
            .and_then(|(sent, span)| bitrate_bps(sent, span));
        let headroom = current
            .send_rate_bps
            .zip(sent_bps.filter(|bps| *bps > 0))
            .map(|(rate, media)| rate as f64 / media as f64);
        let headroom_ev = below(Input::Headroom, headroom, &thresholds.transport.headroom);

        summary.lost_bytes = lost_bytes;
        summary.lost_packets = lost_packets;
        summary.loss_ratio = loss_ratio;
        summary.loss_verdict = loss_ev.verdict;
        summary.headroom = headroom;
        summary.headroom_verdict = headroom_ev.verdict;
        summary.credit_stalls = credit_stalls;
        summary.credit_stalled_ms = credit_stalled.map(duration_ms);
    } else {
        // Viewer role NEVER grades local QUIC uplink loss or headroom as video downlink loss.
        summary.streams_evicted = delta(|t| t.streams_evicted);
    }

    if summary.stale {
        summary.rtt_verdict = Verdict::Unknown;
        summary.loss_verdict = Verdict::Unknown;
        summary.headroom_verdict = Verdict::Unknown;
        summary.verdict = Verdict::Unknown;
        return (summary, reset);
    }

    if summary.rtt_verdict >= Verdict::Degraded {
        signals.push(AnomalySignal::HighRtt);
    }
    if summary.loss_verdict >= Verdict::Degraded {
        signals.push(AnomalySignal::UplinkLoss);
    }
    if summary.headroom_verdict >= Verdict::Degraded {
        signals.push(AnomalySignal::LowHeadroom);
    }
    let mut extra_verdict = Verdict::Unknown;
    if summary.credit_stalls.is_some_and(|count| count > 0) {
        signals.push(AnomalySignal::CreditStall);
        extra_verdict = extra_verdict.max(Verdict::Degraded);
    }
    if summary.streams_evicted.is_some_and(|count| count > 0) {
        signals.push(AnomalySignal::StreamsEvicted);
        extra_verdict = extra_verdict.max(Verdict::Degraded);
    }

    summary.verdict = summary
        .rtt_verdict
        .max(summary.loss_verdict)
        .max(summary.headroom_verdict)
        .max(extra_verdict);

    (summary, reset)
}

fn grade_publisher_media(
    previous: Option<&PublisherBaseline>,
    current: &PublisherBaseline,
    interval: Duration,
    input: &PublisherWindowInput,
    transport: &ConnectionSummary,
    thresholds: &Thresholds,
    signals: &mut Vec<AnomalySignal>,
) -> (MediaSummary, Option<Reset>, Verdict) {
    let mut summary = MediaSummary {
        target_bitrate_bps: input.target_bitrate_bps,
        grant_bps: input.grant_bps,
        ..MediaSummary::default()
    };
    let (previous, reset) = match previous {
        None => (None, None),
        Some(prev) if prev.track_key != current.track_key => (None, Some(Reset::Replaced)),
        Some(prev) if publisher_decreased(prev, current) => (None, Some(Reset::Decrease)),
        Some(prev) => (Some(prev), None),
    };

    const ENCODE_BUSY_OVERLOAD_RATIO: f64 = 0.85;
    const ENCODE_MISSED_MIN_BUSY_RATIO: f64 = 0.50;

    let mut measured_encode_overload = false;
    if let Some(prev) = previous {
        let frames = current.frames.saturating_sub(prev.frames);
        let bytes = current.bytes.saturating_sub(prev.bytes);
        let skipped = current.skipped.saturating_sub(prev.skipped);
        let skipped_ratio = ratio(skipped, frames.saturating_add(skipped));
        let skipped_ev = above(Input::Skipped, skipped_ratio, &thresholds.publisher.skipped);

        measured_encode_overload =
            prev.encode_stats
                .zip(current.encode_stats)
                .is_some_and(|(prev_enc, cur_enc)| {
                    let interval_us = interval.as_secs_f64() * 1_000_000.0;
                    if !(interval_us > 0.0 && interval_us.is_finite()) {
                        return false;
                    }
                    let busy_us = cur_enc
                        .encode_busy_us
                        .saturating_sub(prev_enc.encode_busy_us);
                    let busy_ratio = busy_us as f64 / interval_us;
                    let encoded = cur_enc
                        .encoded_frames
                        .saturating_sub(prev_enc.encoded_frames);
                    let missed = cur_enc
                        .encoder_missed_frames
                        .saturating_sub(prev_enc.encoder_missed_frames);
                    let missed_ratio = ratio(missed, encoded.saturating_add(missed));
                    busy_ratio >= ENCODE_BUSY_OVERLOAD_RATIO
                        || (busy_ratio >= ENCODE_MISSED_MIN_BUSY_RATIO
                            && missed_ratio
                                .is_some_and(|r| r >= thresholds.publisher.skipped.unhealthy))
                });

        summary.frames = Some(frames);
        summary.bytes = Some(bytes);
        summary.bitrate_bps = bitrate_bps(bytes, interval);
        summary.skipped_frames = Some(skipped);
        summary.skipped_ratio = skipped_ratio;
        summary.skipped_verdict = skipped_ev.verdict;
        summary.gaps_verdict = skipped_ev.verdict;

        if skipped_ev.verdict >= Verdict::Degraded {
            signals.push(AnomalySignal::EncoderSkipped);
        }
        let encode_overloaded = input.encode_time_overloaded || measured_encode_overload;
        if frames == 0 && skipped == 0 && !encode_overloaded {
            summary.static_content = true;
            summary.codec_verdict = Verdict::Healthy;
        } else {
            summary.codec_verdict = skipped_ev.verdict;
        }
    }

    let encode_overloaded = input.encode_time_overloaded || measured_encode_overload;
    if encode_overloaded {
        signals.push(AnomalySignal::EncoderOverloaded);
        summary.codec_verdict = Verdict::Unhealthy;
    }

    // Never misattribute transport flow-control credit stalls or capture-side frame
    // replacements (`sent.skipped` in `Lane::take`) to local encoder overload.
    // Keep `skipped_verdict` for developer diagnostics and require independent local
    // encoder overload evidence (`encode_stats` or `encode_time_overloaded`) before
    // surfacing ordinary-mode advice.
    let backpressure_ambiguous = transport.credit_stalls.is_some_and(|count| count > 0);
    let overload_verdict = if backpressure_ambiguous {
        Verdict::Unknown
    } else if encode_overloaded {
        Verdict::Unhealthy
    } else if previous.is_some() {
        Verdict::Healthy
    } else {
        Verdict::Unknown
    };

    (summary, reset, overload_verdict)
}

fn grade_viewer_media(
    input: &ViewerWindowInput,
    interval: Duration,
    thresholds: &Thresholds,
    signals: &mut Vec<AnomalySignal>,
) -> MediaSummary {
    let mut summary = MediaSummary {
        frames: input.video_decoded_delta,
        video_gaps: input.video_gaps_delta,
        video_gaps_total: input.video_gaps_total,
        audio_gaps: input.audio_gaps_delta,
        audio_gaps_total: input.audio_gaps_total,
        audio_underruns: input.audio_underruns_delta,
        audio_underruns_total: input.audio_underruns_total,
        decode_errors: input
            .video_errors_delta
            .saturating_add(input.audio_errors_delta),
        decoded_fps: input.decoded_fps,
        ui_fps: input.ui_fps,
        video_mbps: input.video_mbps,
        audio_mbps: input.audio_mbps,
        render_evidence: input.render_evidence,
        ..MediaSummary::default()
    };

    let video_payload_positive = input.video_mbps.is_some_and(|mbps| mbps > 0.0);
    let video_payload_zero = input.video_mbps.is_some_and(|mbps| mbps == 0.0);
    let decoded_positive = input.video_decoded_delta.is_some_and(|frames| frames > 0)
        || input.decoded_fps.is_some_and(|fps| fps > 0.0);
    let decoded_zero = input.video_decoded_delta.is_some_and(|frames| frames == 0)
        || input.decoded_fps.is_some_and(|fps| fps == 0.0);
    let ui_zero = input.video_ui_delta.is_some_and(|frames| frames == 0)
        || input.ui_fps.is_some_and(|fps| fps == 0.0);

    // `video_decoded_delta` counts successfully decoded frames (so video decode errors are
    // disjoint), whereas `moq-audio`'s `Stats::frames` already counts packets read including
    // rejected packets (so audio errors must not be added to the denominator a second time).
    let video_attempts = input
        .video_decoded_delta
        .unwrap_or(0)
        .saturating_add(input.video_errors_delta);
    let audio_attempts = input
        .audio_frames_delta
        .unwrap_or(0)
        .max(input.audio_errors_delta);
    let total_media_frames = video_attempts.saturating_add(audio_attempts);
    let error_ratio = if total_media_frames > 0 {
        ratio(summary.decode_errors, total_media_frames)
    } else if summary.decode_errors > 0 {
        Some(1.0)
    } else {
        None
    };
    let error_ev = above(Input::Errors, error_ratio, &thresholds.viewer.errors);
    summary.error_ratio = error_ratio;
    summary.error_verdict = error_ev.verdict;
    if summary.decode_errors > 0 {
        signals.push(AnomalySignal::DecodeError);
    }

    let mut gaps_verdict = error_ev.verdict;
    if input.video_gaps_delta > 0 {
        signals.push(AnomalySignal::VideoGap);
        gaps_verdict = gaps_verdict.max(Verdict::Degraded);
    }
    if input.audio_gaps_delta > 0 {
        signals.push(AnomalySignal::AudioGap);
        gaps_verdict = gaps_verdict.max(Verdict::Degraded);
    }
    if input.audio_underruns_delta > 0 {
        signals.push(AnomalySignal::AudioUnderrun);
        gaps_verdict = gaps_verdict.max(Verdict::Degraded);
    }

    let any_media_error_or_gap = input.video_gaps_delta > 0
        || input.audio_gaps_delta > 0
        || input.audio_underruns_delta > 0
        || summary.decode_errors > 0;
    let static_screen = video_payload_zero && decoded_zero && !any_media_error_or_gap;
    summary.static_content = static_screen;

    if !any_media_error_or_gap
        && (decoded_positive || static_screen || input.audio_frames_delta.is_some_and(|n| n > 0))
    {
        gaps_verdict = gaps_verdict.max(Verdict::Healthy);
    }
    summary.gaps_verdict = gaps_verdict;

    summary.codec_verdict = if video_payload_positive && decoded_zero {
        signals.push(AnomalySignal::VideoPayloadWithoutDecode);
        Verdict::Unhealthy
    } else if decoded_positive || static_screen {
        Verdict::Healthy
    } else {
        Verdict::Unknown
    };

    // Without foreground render evidence, late and stalled MUST remain Unknown and
    // DecodedWithoutUi MUST NOT trigger.
    if input.render_evidence == RenderEvidence::Available {
        // All desktop players increment `decoded` before scheduler late-frame drops, so late
        // frames are already included in `video_decoded_delta` and must not be added again.
        let late_denom = input
            .video_decoded_delta
            .unwrap_or(0)
            .max(input.video_late_delta.unwrap_or(0));
        let late_ratio = input
            .video_late_delta
            .and_then(|late| ratio(late, late_denom));
        let late_ev = above(Input::Late, late_ratio, &thresholds.viewer.late);
        summary.late_frames = input.video_late_delta;
        summary.late_ratio = late_ratio;
        summary.late_verdict = late_ev.verdict;
        if late_ev.verdict >= Verdict::Degraded {
            signals.push(AnomalySignal::LateFrames);
        }

        let stalled_ratio = if static_screen {
            None
        } else {
            input
                .video_stalled_delta
                .map(|stalled| stalled.as_nanos() as f64 / interval.as_nanos() as f64)
        };
        let stalled_ev = above(Input::Stalled, stalled_ratio, &thresholds.viewer.stalled);
        summary.stalled_ratio = stalled_ratio;
        summary.stalled_verdict = stalled_ev.verdict;
        if stalled_ev.verdict >= Verdict::Degraded {
            signals.push(AnomalySignal::PlayoutStall);
        }

        let ui_cadence_verdict = if decoded_positive && ui_zero {
            signals.push(AnomalySignal::VideoDecodedWithoutUi);
            Verdict::Unhealthy
        } else if decoded_positive || static_screen {
            Verdict::Healthy
        } else {
            Verdict::Unknown
        };
        summary.render_verdict = late_ev
            .verdict
            .max(stalled_ev.verdict)
            .max(ui_cadence_verdict);
    }

    summary
}

fn transport_decreased(previous: &TransportSnapshot, current: &TransportSnapshot) -> bool {
    let down = |get: fn(&TransportSnapshot) -> Option<u64>| {
        get(previous)
            .zip(get(current))
            .is_some_and(|(prev, cur)| cur < prev)
    };
    down(|t| t.sent_bytes)
        || down(|t| t.lost_bytes)
        || down(|t| t.lost_packets)
        || down(|t| t.streams_evicted)
        || down(|t| t.credit_stalls)
        || previous
            .credit_stalled
            .zip(current.credit_stalled)
            .is_some_and(|(prev, cur)| cur < prev)
}

fn publisher_decreased(previous: &PublisherBaseline, current: &PublisherBaseline) -> bool {
    current.frames < previous.frames
        || current.bytes < previous.bytes
        || current.keyframes < previous.keyframes
        || current.skipped < previous.skipped
        || previous
            .encode_stats
            .zip(current.encode_stats)
            .is_some_and(|(prev, cur)| {
                cur.encoded_frames < prev.encoded_frames
                    || cur.encoder_missed_frames < prev.encoder_missed_frames
                    || cur.encode_busy_us < prev.encode_busy_us
            })
}

fn ratio(count: u64, of: u64) -> Option<f64> {
    (of > 0).then(|| count as f64 / of as f64)
}

fn bitrate_bps(bytes: u64, interval: Duration) -> Option<u64> {
    let nanos = interval.as_nanos();
    if nanos == 0 {
        return None;
    }
    let bits = u128::from(bytes) * 8 * 1_000_000_000;
    u64::try_from(bits / nanos).ok()
}

fn duration_ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

fn above(input: Input, value: Option<f64>, limits: &Limits<f64>) -> Evidence {
    let verdict = match value {
        None => Verdict::Unknown,
        Some(value) if value >= limits.unhealthy => Verdict::Unhealthy,
        Some(value) if value >= limits.degraded => Verdict::Degraded,
        Some(_) => Verdict::Healthy,
    };
    Evidence {
        input,
        value,
        verdict,
    }
}

fn below(input: Input, value: Option<f64>, limits: &Limits<f64>) -> Evidence {
    let verdict = match value {
        None => Verdict::Unknown,
        Some(value) if value < limits.unhealthy => Verdict::Unhealthy,
        Some(value) if value < limits.degraded => Verdict::Degraded,
        Some(_) => Verdict::Healthy,
    };
    Evidence {
        input,
        value,
        verdict,
    }
}

fn dedup_signals(signals: &mut Vec<AnomalySignal>) {
    signals.sort();
    signals.dedup();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    fn ms(v: u64) -> Duration {
        Duration::from_millis(v)
    }

    fn relay_transport(
        session_id: u64,
        rtt_ms: u64,
        send_rate_bps: u64,
        sent_bytes: u64,
        lost_bytes: u64,
    ) -> TransportSnapshot {
        TransportSnapshot {
            attribution: TransportAttribution::Attributable { session_id },
            rtt: Some(ms(rtt_ms)),
            send_rate_bps: Some(send_rate_bps),
            sent_bytes: Some(sent_bytes),
            lost_bytes: Some(lost_bytes),
            lost_packets: Some(lost_bytes / 1200),
            streams_evicted: Some(0),
            credit_stalls: Some(0),
            credit_stalled: Some(Duration::ZERO),
            sample_age: Some(ms(10)),
        }
    }

    fn healthy_viewer_window(second: u64) -> ViewerWindowInput {
        ViewerWindowInput {
            start: secs(second),
            end: secs(second + 1),
            age: Duration::ZERO,
            demand_active: true,
            video_generation: Some(1),
            audio_generation: Some(1),
            video_mbps: Some(3.0),
            audio_mbps: Some(0.096),
            decoded_fps: Some(30.0),
            ui_fps: Some(30.0),
            video_decoded_delta: Some(30),
            video_ui_delta: Some(30),
            video_late_delta: Some(0),
            video_stalled_delta: Some(Duration::ZERO),
            audio_frames_delta: Some(50),
            render_evidence: RenderEvidence::Available,
            transport: relay_transport(1, 25, 10_000_000, (second + 1) * 100_000, 50_000),
            ..ViewerWindowInput::default()
        }
    }

    #[test]
    fn viewer_ignores_local_quic_uplink_loss_and_headroom() {
        let mut tracker = SessionTracker::new(Role::Viewer, 1);
        // Even with 50% local QUIC uplink loss and tiny send_rate_bps, a viewer must NOT
        // treat its own uplink loss as video downlink loss.
        let mut first = healthy_viewer_window(0);
        first.transport = relay_transport(1, 20, 100_000, 1_000_000, 500_000);
        let mut second = healthy_viewer_window(1);
        second.transport = relay_transport(1, 20, 100_000, 2_000_000, 1_000_000);

        let w1 = tracker.observe_viewer(&first).unwrap();
        let w2 = tracker.observe_viewer(&second).unwrap();
        for w in [w1, w2] {
            assert_eq!(w.verdict, Verdict::Healthy);
            assert_eq!(w.transport.loss_ratio, None);
            assert_eq!(w.transport.loss_verdict, Verdict::Unknown);
            assert_eq!(w.transport.headroom, None);
            assert_eq!(w.transport.headroom_verdict, Verdict::Unknown);
            assert_eq!(w.transport.rtt_verdict, Verdict::Healthy);
            assert!(w.signals.is_empty());
        }
        assert_eq!(tracker.view().debounced, Verdict::Healthy);
    }

    #[test]
    fn viewer_static_screen_does_not_false_alert_stall() {
        let mut tracker = SessionTracker::new(Role::Viewer, 1);
        for second in 0..5 {
            let input = ViewerWindowInput {
                start: secs(second),
                end: secs(second + 1),
                demand_active: true,
                video_mbps: Some(0.0),
                audio_mbps: Some(0.0),
                decoded_fps: Some(0.0),
                ui_fps: Some(0.0),
                video_decoded_delta: Some(0),
                video_ui_delta: Some(0),
                video_late_delta: Some(0),
                video_stalled_delta: Some(Duration::ZERO),
                render_evidence: RenderEvidence::Available,
                ..ViewerWindowInput::default()
            };
            let window = tracker.observe_viewer(&input).unwrap();
            assert!(window.media.static_content);
            assert_eq!(window.verdict, Verdict::Healthy);
            assert!(window.signals.is_empty());
        }
        assert_eq!(tracker.view().debounced, Verdict::Healthy);
    }

    #[test]
    fn viewer_payload_without_decode_triggers_after_two_severe_windows_and_recovers_after_three() {
        let mut tracker = SessionTracker::new(Role::Viewer, 1);
        let w0 = tracker.observe_viewer(&healthy_viewer_window(0)).unwrap();
        assert_eq!(w0.verdict, Verdict::Healthy);
        assert_eq!(tracker.view().debounced, Verdict::Healthy);

        let broken = |second| ViewerWindowInput {
            video_mbps: Some(2.4),
            decoded_fps: Some(0.0),
            ui_fps: Some(0.0),
            video_decoded_delta: Some(0),
            video_ui_delta: Some(0),
            ..healthy_viewer_window(second)
        };

        // Isolated severe window does not trigger debounced alert.
        let w1 = tracker.observe_viewer(&broken(1)).unwrap();
        assert_eq!(w1.verdict, Verdict::Unhealthy);
        assert!(
            w1.signals
                .contains(&AnomalySignal::VideoPayloadWithoutDecode)
        );
        assert_eq!(tracker.view().debounced, Verdict::Healthy);

        // Second consecutive severe window triggers Unhealthy.
        let w2 = tracker.observe_viewer(&broken(2)).unwrap();
        assert_eq!(w2.verdict, Verdict::Unhealthy);
        assert_eq!(tracker.view().debounced, Verdict::Unhealthy);

        // Two healthy windows are not enough to recover; third recovers cleanly.
        tracker.observe_viewer(&healthy_viewer_window(3)).unwrap();
        assert_eq!(tracker.view().debounced, Verdict::Unhealthy);
        tracker.observe_viewer(&healthy_viewer_window(4)).unwrap();
        assert_eq!(tracker.view().debounced, Verdict::Unhealthy);
        tracker.observe_viewer(&healthy_viewer_window(5)).unwrap();
        assert_eq!(tracker.view().debounced, Verdict::Healthy);
    }

    #[test]
    fn viewer_decoded_without_ui_only_triggers_with_foreground_render_evidence() {
        let mut fg = SessionTracker::new(Role::Viewer, 1);
        let mut bg = SessionTracker::new(Role::Viewer, 1);
        let mut headless = SessionTracker::new(Role::Viewer, 1);

        for second in 0..3 {
            let mut input = ViewerWindowInput {
                ui_fps: Some(0.0),
                video_ui_delta: Some(0),
                video_late_delta: Some(10),
                video_stalled_delta: Some(ms(200)),
                ..healthy_viewer_window(second)
            };
            input.render_evidence = RenderEvidence::Available;
            let w_fg = fg.observe_viewer(&input).unwrap();
            assert!(w_fg.signals.contains(&AnomalySignal::VideoDecodedWithoutUi));
            assert_eq!(w_fg.media.late_verdict, Verdict::Unhealthy);
            assert_eq!(w_fg.media.stalled_verdict, Verdict::Unhealthy);

            input.render_evidence = RenderEvidence::Background;
            let w_bg = bg.observe_viewer(&input).unwrap();
            assert!(!w_bg.signals.contains(&AnomalySignal::VideoDecodedWithoutUi));
            assert_eq!(w_bg.media.late_ratio, None);
            assert_eq!(w_bg.media.late_verdict, Verdict::Unknown);
            assert_eq!(w_bg.media.stalled_ratio, None);
            assert_eq!(w_bg.media.stalled_verdict, Verdict::Unknown);
            assert_eq!(w_bg.media.render_verdict, Verdict::Unknown);

            input.render_evidence = RenderEvidence::Unavailable;
            let w_hl = headless.observe_viewer(&input).unwrap();
            assert!(!w_hl.signals.contains(&AnomalySignal::VideoDecodedWithoutUi));
            assert_eq!(w_hl.media.late_verdict, Verdict::Unknown);
            assert_eq!(w_hl.media.stalled_verdict, Verdict::Unknown);
        }

        assert_eq!(fg.view().debounced, Verdict::Unhealthy);
        assert_eq!(bg.view().debounced, Verdict::Healthy);
        assert_eq!(headless.view().debounced, Verdict::Healthy);
    }

    #[test]
    fn three_consecutive_degraded_windows_trigger_and_non_overlapping_rejects_overlap() {
        let mut tracker = SessionTracker::new(Role::Viewer, 1);
        let gap_window = |second| ViewerWindowInput {
            video_gaps_delta: 1,
            video_gaps_total: second + 1,
            ..healthy_viewer_window(second)
        };

        let w0 = tracker.observe_viewer(&gap_window(0)).unwrap();
        assert_eq!(w0.verdict, Verdict::Degraded);
        assert!(w0.signals.contains(&AnomalySignal::VideoGap));
        assert_eq!(tracker.view().debounced, Verdict::Unknown);

        // Overlapping window must be rejected so one anomaly cannot trigger multiple windows.
        let mut overlap = gap_window(0);
        overlap.start = ms(500);
        overlap.end = ms(1500);
        assert!(tracker.observe_viewer(&overlap).is_none());

        tracker.observe_viewer(&gap_window(1)).unwrap();
        assert_eq!(tracker.view().debounced, Verdict::Unknown);

        tracker.observe_viewer(&gap_window(2)).unwrap();
        assert_eq!(tracker.view().debounced, Verdict::Degraded);
    }

    #[test]
    fn resets_clear_alerts_on_generation_change_no_demand_stale_and_stop_sampling() {
        let trigger_unhealthy = |tracker: &mut SessionTracker| {
            let severe = |second| ViewerWindowInput {
                video_mbps: Some(2.0),
                decoded_fps: Some(0.0),
                video_decoded_delta: Some(0),
                ..healthy_viewer_window(second)
            };
            tracker.observe_viewer(&severe(0)).unwrap();
            tracker.observe_viewer(&severe(1)).unwrap();
            assert_eq!(tracker.view().debounced, Verdict::Unhealthy);
        };

        // Generation replacement
        let mut t = SessionTracker::new(Role::Viewer, 1);
        trigger_unhealthy(&mut t);
        assert!(t.sync_generation(2));
        assert_eq!(t.view().debounced, Verdict::Unknown);
        assert!(t.view().latest.is_none());

        // No demand
        let mut t = SessionTracker::new(Role::Viewer, 1);
        trigger_unhealthy(&mut t);
        let mut idle = healthy_viewer_window(2);
        idle.demand_active = false;
        assert!(t.observe_viewer(&idle).is_none());
        assert_eq!(t.view().debounced, Verdict::Unknown);

        // Stale sample (>5s)
        let mut t = SessionTracker::new(Role::Viewer, 1);
        trigger_unhealthy(&mut t);
        let mut stale = healthy_viewer_window(2);
        stale.age = secs(6);
        let w = t.observe_viewer(&stale).unwrap();
        assert!(w.stale);
        assert_eq!(w.verdict, Verdict::Unknown);
        assert_eq!(t.view().debounced, Verdict::Unknown);

        // Stop sampling
        let mut t = SessionTracker::new(Role::Viewer, 1);
        trigger_unhealthy(&mut t);
        t.reset(Reset::SamplingStopped);
        assert_eq!(t.view().debounced, Verdict::Unknown);
        assert!(!t.view().active);
        assert!(t.view().latest.is_none());

        // Direct Reset::Stale (e.g. interrupted playback tick) clears live signals while
        // preserving bounded historical export windows and transitions.
        let mut t = SessionTracker::new(Role::Viewer, 1);
        trigger_unhealthy(&mut t);
        assert!(t.view().latest.is_some());
        t.reset(Reset::Stale);
        assert_eq!(t.view().debounced, Verdict::Unknown);
        assert!(t.view().latest.is_none());
        assert!(!t.recent_windows().is_empty());
        assert!(!t.transitions().is_empty());
    }

    #[test]
    fn viewer_decoder_and_audio_generation_changes_reset_streaks_and_alerts() {
        // Confirmed decoder alert clears immediately when decoder generation changes or is removed.
        let mut t = SessionTracker::new(Role::Viewer, 1);
        let severe_video = |second, video_gen| ViewerWindowInput {
            video_generation: video_gen,
            audio_generation: Some(1),
            video_mbps: Some(2.0),
            decoded_fps: Some(0.0),
            video_decoded_delta: Some(0),
            ..healthy_viewer_window(second)
        };
        t.observe_viewer(&severe_video(0, Some(1))).unwrap();
        t.observe_viewer(&severe_video(1, Some(1))).unwrap();
        assert_eq!(t.view().debounced, Verdict::Unhealthy);

        // Swapping to video decoder generation 2 resets before grading the new window.
        let swapped = t
            .observe_viewer(&ViewerWindowInput {
                video_generation: Some(2),
                audio_generation: Some(1),
                ..healthy_viewer_window(2)
            })
            .unwrap();
        assert_eq!(swapped.reset, Some(Reset::Replaced));
        assert_eq!(t.view().debounced, Verdict::Healthy);

        // Two audio gap windows on audio generation 1 + one on generation 2 must NOT combine into 3.
        let mut t2 = SessionTracker::new(Role::Viewer, 2);
        let audio_gap = |second, audio_gen| ViewerWindowInput {
            video_generation: Some(1),
            audio_generation: audio_gen,
            audio_gaps_delta: 1,
            audio_gaps_total: second + 1,
            ..healthy_viewer_window(second)
        };
        t2.observe_viewer(&audio_gap(0, Some(1))).unwrap();
        t2.observe_viewer(&audio_gap(1, Some(1))).unwrap();
        assert_eq!(t2.view().debounced, Verdict::Unknown);
        let w2 = t2.observe_viewer(&audio_gap(2, Some(2))).unwrap();
        assert_eq!(w2.reset, Some(Reset::Replaced));
        assert_eq!(t2.view().debounced, Verdict::Unknown);

        // Removing the audio reader (Some(2) -> None) also resets streaks.
        let w3 = t2.observe_viewer(&audio_gap(3, None)).unwrap();
        assert_eq!(w3.reset, Some(Reset::Replaced));
        assert_eq!(t2.view().debounced, Verdict::Unknown);
    }

    #[test]
    fn viewer_late_and_audio_error_ratios_hit_exact_five_percent_boundary_without_double_counting()
    {
        // 1 late frame out of 20 decoded frames = 5.00% (>= 0.05 Unhealthy threshold).
        let mut late_tracker = SessionTracker::new(Role::Viewer, 1);
        let late_w = late_tracker
            .observe_viewer(&ViewerWindowInput {
                video_decoded_delta: Some(20),
                video_ui_delta: Some(19),
                decoded_fps: Some(20.0),
                ui_fps: Some(19.0),
                video_late_delta: Some(1),
                render_evidence: RenderEvidence::Available,
                ..healthy_viewer_window(0)
            })
            .unwrap();
        assert!((late_w.media.late_ratio.unwrap() - 0.05).abs() < 1e-12);
        assert_eq!(late_w.media.late_verdict, Verdict::Unhealthy);

        // 1 refused audio packet out of 20 read audio packets (Stats::frames already includes
        // refused packets) = 5.00% (>= 0.05 Unhealthy threshold).
        let mut err_tracker = SessionTracker::new(Role::Viewer, 2);
        let err_w = err_tracker
            .observe_viewer(&ViewerWindowInput {
                video_decoded_delta: Some(0),
                video_ui_delta: Some(0),
                decoded_fps: Some(0.0),
                ui_fps: Some(0.0),
                video_mbps: Some(0.0),
                audio_frames_delta: Some(20),
                audio_errors_delta: 1,
                ..healthy_viewer_window(0)
            })
            .unwrap();
        assert!((err_w.media.error_ratio.unwrap() - 0.05).abs() < 1e-12);
        assert_eq!(err_w.media.error_verdict, Verdict::Unhealthy);
    }

    #[test]
    fn publisher_overload_advice_requires_confirmed_local_overload_above_720p() {
        let make = |sec: u64,
                    frames: u64,
                    skipped: u64,
                    limit: (u32, u32),
                    size: (u32, u32),
                    credit_stalls: u64,
                    encode_time_overloaded: bool| PublisherWindowInput {
            start: secs(sec),
            end: secs(sec + 1),
            demand_active: true,
            track_key: Some("video/0.avc3".into()),
            frames,
            bytes: frames * 12_000,
            keyframes: sec + 1,
            skipped,
            target_bitrate_bps: Some(4_000_000),
            encode_time_overloaded,
            send_limit: Some(limit),
            published_size: Some(size),
            transport: TransportSnapshot {
                credit_stalls: Some(credit_stalls),
                ..relay_transport(1, 20, 12_000_000, (sec + 1) * 400_000, 0)
            },
            ..PublisherWindowInput::default()
        };

        // Capture-only skipped replacements (encode_time_overloaded=false) at 1080p still grade
        // skipped_verdict for developer diagnostics, but NEVER fire ordinary-mode 720p advice —
        // even with unattributed transport.
        let mut capture_only = SessionTracker::new(Role::Publisher, 10);
        for (sec, frames, skipped) in [(0, 28, 0), (1, 56, 2), (2, 84, 4), (3, 112, 6)] {
            let mut input = make(sec, frames, skipped, (1920, 1080), (1920, 1080), 0, false);
            input.transport = TransportSnapshot {
                attribution: TransportAttribution::Unattributed,
                ..Default::default()
            };
            capture_only.observe_publisher(&input).unwrap();
        }
        assert_eq!(capture_only.view().debounced, Verdict::Unhealthy);
        assert!(
            capture_only
                .view()
                .latest
                .unwrap()
                .signals
                .contains(&AnomalySignal::EncoderSkipped)
        );
        assert!(!capture_only.view().suggest_720p_next_share);

        // Confirmed local encoder overload (encode_time_overloaded=true) at 1080p triggers
        // gentle 720p advice after 2 consecutive windows and recovers after 3 healthy windows.
        let mut tracker = SessionTracker::new(Role::Publisher, 1);
        tracker
            .observe_publisher(&make(0, 30, 0, (1920, 1080), (1920, 1080), 0, false))
            .unwrap();
        assert!(!tracker.view().suggest_720p_next_share);

        tracker
            .observe_publisher(&make(1, 60, 0, (1920, 1080), (1920, 1080), 0, true))
            .unwrap();
        assert!(!tracker.view().suggest_720p_next_share);

        tracker
            .observe_publisher(&make(2, 90, 0, (1920, 1080), (1920, 1080), 0, true))
            .unwrap();
        assert!(tracker.view().suggest_720p_next_share);

        // 3 consecutive non-overloaded windows clear the suggestion.
        for sec in 3..6 {
            tracker
                .observe_publisher(&make(
                    sec,
                    (sec + 1) * 30,
                    0,
                    (1920, 1080),
                    (1920, 1080),
                    0,
                    false,
                ))
                .unwrap();
        }
        assert!(!tracker.view().suggest_720p_next_share);

        // Already 720p must NEVER repeat a "try 720p" suggestion even with confirmed overload.
        let mut p720 = SessionTracker::new(Role::Publisher, 2);
        p720.observe_publisher(&make(0, 30, 0, (1280, 720), (1280, 720), 0, false))
            .unwrap();
        p720.observe_publisher(&make(1, 60, 0, (1280, 720), (1280, 720), 0, true))
            .unwrap();
        p720.observe_publisher(&make(2, 90, 0, (1280, 720), (1280, 720), 0, true))
            .unwrap();
        assert_eq!(p720.view().debounced, Verdict::Unhealthy);
        assert!(!p720.view().suggest_720p_next_share);

        // Transport credit stalls mean backpressure cannot be excluded -> no local overload advice.
        let mut bp = SessionTracker::new(Role::Publisher, 3);
        bp.observe_publisher(&make(0, 30, 0, (1920, 1080), (1920, 1080), 0, false))
            .unwrap();
        bp.observe_publisher(&make(1, 60, 0, (1920, 1080), (1920, 1080), 2, true))
            .unwrap();
        bp.observe_publisher(&make(2, 90, 0, (1920, 1080), (1920, 1080), 5, true))
            .unwrap();
        assert!(!bp.view().suggest_720p_next_share);

        // Low connection headroom alone NEVER triggers local encoder overload advice.
        let mut low_hr = SessionTracker::new(Role::Publisher, 4);
        for sec in 0..4 {
            let mut input = make(sec, (sec + 1) * 30, 0, (1920, 1080), (1920, 1080), 0, false);
            input.transport = relay_transport(1, 20, 2_000_000, (sec + 1) * 500_000, 0);
            low_hr.observe_publisher(&input).unwrap();
        }
        assert_eq!(low_hr.view().debounced, Verdict::Unhealthy);
        assert!(
            low_hr
                .view()
                .latest
                .unwrap()
                .signals
                .contains(&AnomalySignal::LowHeadroom)
        );
        assert!(!low_hr.view().suggest_720p_next_share);

        // Unwatched publisher (no demand) resets immediately and does not grade headroom.
        let mut unwatched = make(4, 150, 0, (1920, 1080), (1920, 1080), 0, false);
        unwatched.demand_active = false;
        assert!(low_hr.observe_publisher(&unwatched).is_none());
        assert_eq!(low_hr.view().debounced, Verdict::Unknown);
    }

    #[test]
    fn export_json_is_bounded_and_strips_private_strings() {
        let mut tracker = SessionTracker::new(Role::Publisher, 9);
        for sec in 0..80 {
            let input = PublisherWindowInput {
                start: secs(sec),
                end: secs(sec + 1),
                demand_active: true,
                track_key: Some(
                    "https://10.1.2.3/moqcast.screen/My-MacBook?token=SECRET_TOKEN/WindowTitle"
                        .into(),
                ),
                frames: (sec + 1) * 30,
                bytes: (sec + 1) * 300_000,
                keyframes: sec + 1,
                skipped: if sec % 4 == 0 {
                    sec
                } else {
                    sec.saturating_sub(1)
                },
                send_limit: Some((1920, 1080)),
                published_size: Some((1920, 1080)),
                transport: relay_transport(1, 25, 10_000_000, (sec + 1) * 350_000, 0),
                ..PublisherWindowInput::default()
            };
            let _ = tracker.observe_publisher(&input);
        }
        let exported = tracker.export_json();
        assert_eq!(
            exported["recent_windows"].as_array().unwrap().len(),
            MAX_EXPORT_WINDOWS
        );
        assert!(exported["transitions"].as_array().unwrap().len() <= MAX_EXPORT_TRANSITIONS);
        let serialized = serde_json::to_string(&exported).unwrap();
        for forbidden in [
            "10.1.2.3",
            "moqcast.screen/",
            "My-MacBook",
            "SECRET_TOKEN",
            "WindowTitle",
            "https://",
        ] {
            assert!(
                !serialized.contains(forbidden),
                "exported health JSON must never contain {forbidden}"
            );
        }
    }
}
