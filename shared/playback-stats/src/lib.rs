//! Session-owned, opt-in observations of media payload, decoded output and unique UI frames.
use std::collections::VecDeque;
use std::fmt;
use std::future::Future;
use std::sync::atomic::{
    AtomicBool, AtomicU64,
    Ordering::{AcqRel, Acquire, Relaxed, Release},
};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::task::{Poll, Waker};
use std::time::{Duration, Instant};

const PERIOD: Duration = Duration::from_secs(1);
const WINDOW: Duration = Duration::from_secs(60);
const MIN_INTERVAL: Duration = Duration::from_millis(250);
const AUDIO_POLL_LEAD: Duration = Duration::from_millis(25);
const AUDIO_POLL_QUIET_NS: u64 = 250_000_000;
// Strictly below one 1-second sampling period so stopped UI updates cannot span
// two consecutive windows and confirm a false severe render alert.
const FOREGROUND_HEARTBEAT_TTL: Duration = Duration::from_millis(950);
const POINTS: usize = 61;
const EVENTS: usize = 64;

/// Foreground rendering visibility reported by the player UI.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RenderState {
    #[default]
    Unavailable,
    Background,
    Available,
}

/// Reason a session observer must immediately reset its debounced state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowReset {
    SamplingStopped,
    SessionEnded,
    Interrupted,
    TrackReplaced,
}

/// One completed non-overlapping 1-second watch window emitted to an observer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowObservation {
    pub start: Duration,
    pub end: Duration,
    pub interrupted: bool,
    pub codec_generation: Option<u64>,
    pub audio_generation: Option<u64>,
    pub video_mbps: Option<f64>,
    pub audio_mbps: Option<f64>,
    pub decoded_fps: Option<f64>,
    pub ui_fps: Option<f64>,
    pub video_decoded_delta: Option<u64>,
    pub video_ui_delta: Option<u64>,
    pub video_gaps_delta: u64,
    pub video_gaps_total: u64,
    pub video_late_delta: Option<u64>,
    pub video_errors_delta: u64,
    pub audio_gaps_delta: u64,
    pub audio_gaps_total: u64,
    pub audio_frames_delta: Option<u64>,
    pub audio_errors_delta: u64,
    pub audio_underruns_delta: u64,
    pub audio_underruns_total: u64,
    pub render_state: RenderState,
}

/// Events emitted synchronously by the playback stats sampler to a session observer.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WindowEvent {
    Window(WindowObservation),
    Reset(WindowReset),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    pub start: f64,
    pub at: f64,
    pub decoded_fps: Option<f64>,
    pub ui_fps: Option<f64>,
    pub video_mbps: Option<f64>,
    pub audio_mbps: Option<f64>,
    pub codec_generation: Option<u64>,
    pub audio_generation: Option<u64>,
}

/// Final cumulative payload captured when a track reader stops mid-window,
/// preserving its covered span without forging a full-second rate sample.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FinalPayload {
    pub generation: u64,
    pub bytes: u64,
    pub start: f64,
    pub at: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkKind {
    User,
    DecoderChanged,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mark {
    pub at: f64,
    pub kind: MarkKind,
}

#[derive(Debug, Clone)]
pub struct StatsSnapshot {
    pub generation: u64,
    pub enabled: bool,
    pub now: f64,
    pub samples: Vec<Sample>,
    pub marks: Vec<Mark>,
    pub missed: u64,
    pub overwritten_marks: u64,
    pub audio_gaps: u64,
    pub final_video: Option<FinalPayload>,
    pub final_audio: Option<FinalPayload>,
}

#[derive(Default, Debug, Clone)]
pub struct PlaybackStats(Arc<Mutex<Option<Arc<Session>>>>);

#[derive(Debug)]
pub struct WatchSession {
    owner: PlaybackStats,
    session: Arc<Session>,
}

#[derive(Clone, Copy, Debug)]
struct SessionClock {
    origin: Instant,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    boot_origin: Option<Duration>,
}

impl SessionClock {
    fn new() -> Self {
        Self {
            origin: Instant::now(),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            boot_origin: sleep_aware_time(),
        }
    }

    fn now(&self) -> Duration {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Some(origin) = self.boot_origin
            && let Some(now) = sleep_aware_time()
        {
            return now.saturating_sub(origin);
        }
        self.origin.elapsed()
    }

    fn now_ns(&self) -> u64 {
        duration_ns(self.now())
    }
}

impl Default for SessionClock {
    fn default() -> Self {
        Self::new()
    }
}

fn duration_ns(d: Duration) -> u64 {
    u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn sleep_aware_time() -> Option<Duration> {
    // Include suspend time so a wake-up cannot look like a short high-rate interval.
    #[cfg(target_os = "linux")]
    let clock = libc::CLOCK_BOOTTIME;
    #[cfg(target_os = "macos")]
    let clock = libc::CLOCK_MONOTONIC;
    let mut ts = std::mem::MaybeUninit::<libc::timespec>::uninit();
    // SAFETY: clock_gettime initializes this timespec on success only.
    let ts = unsafe {
        if libc::clock_gettime(clock, ts.as_mut_ptr()) != 0 {
            return None;
        }
        ts.assume_init()
    };
    Some(Duration::new(
        ts.tv_sec.try_into().ok()?,
        ts.tv_nsec.try_into().ok()?,
    ))
}

#[derive(Default, Debug)]
struct Counts {
    enabled: AtomicBool,
    decoded: AtomicU64,
    gaps: AtomicU64,
    decode_errors: AtomicU64,
    late: AtomicU64,
}

type PayloadRead = Box<dyn Fn() -> u64 + Send + Sync + 'static>;

#[derive(Default)]
struct VideoSourceState {
    source_id: u64,
    retired: bool,
    read: Option<PayloadRead>,
}

#[derive(Default)]
struct VideoSource(Mutex<VideoSourceState>);

impl VideoSource {
    fn retired() -> Self {
        Self(Mutex::new(VideoSourceState {
            source_id: 0,
            retired: true,
            read: None,
        }))
    }

    fn set(&self, read: PayloadRead) {
        let mut state = self.0.lock().unwrap();
        if state.retired {
            return;
        }
        state.source_id = state.source_id.wrapping_add(1);
        state.read = Some(read);
    }

    fn read(&self) -> Option<(u64, u64)> {
        let state = self.0.lock().unwrap();
        if state.retired {
            return None;
        }
        state.read.as_ref().map(|read| (state.source_id, read()))
    }

    fn retire(&self) {
        let mut state = self.0.lock().unwrap();
        state.retired = true;
        state.read = None;
    }
}

impl fmt::Debug for VideoSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = self.0.lock().unwrap();
        f.debug_struct("VideoSource")
            .field("source_id", &state.source_id)
            .field("retired", &state.retired)
            .field("attached", &state.read.is_some())
            .finish()
    }
}

#[derive(Clone, Debug)]
pub struct DecoderCounter {
    counts: Arc<Counts>,
    source: Arc<VideoSource>,
    session: Weak<Session>,
}

impl DecoderCounter {
    /// Register a read-only live cumulative byte source for the active video reader.
    pub fn set_payload_source(&self, read: impl Fn() -> u64 + Send + Sync + 'static) {
        self.source.set(Box::new(read));
    }

    pub fn decoded(&self) {
        if self.counts.enabled.load(Relaxed) {
            self.counts.decoded.fetch_add(1, Relaxed);
        }
    }

    /// Count one video stream `Read::Gap` discontinuity observed by the active decoder.
    pub fn gap(&self) {
        if self.counts.enabled.load(Relaxed) {
            self.counts.gaps.fetch_add(1, Relaxed);
        }
    }

    /// Count one video decoder error observed by the active decoder.
    pub fn decode_error(&self) {
        if self.counts.enabled.load(Relaxed) {
            self.counts.decode_errors.fetch_add(1, Relaxed);
        }
    }

    /// Count decoded video frames discarded as late before presentation.
    pub fn late(&self, count: u64) {
        if count > 0 && self.counts.enabled.load(Relaxed) {
            self.counts.late.fetch_add(count, Relaxed);
        }
    }

    /// Record the final cumulative payload when the video reader finishes mid-window
    /// and retire its source so the next full-second tick does not forge a partial rate.
    pub fn finish(&self) {
        if let Some(session) = self.session.upgrade() {
            let mut h = session.state.lock().unwrap();
            if h.enabled
                && !h.closed
                && h.video.is_current(&self.source)
                && let Some((_, bytes)) = self.source.read()
                && let Some(decoder) = &h.decoder
            {
                let at = session.clock.now().as_secs_f64();
                let start = h.last_tick.max(h.video.attached_at).as_secs_f64();
                h.final_video = Some(FinalPayload {
                    generation: decoder.generation,
                    bytes,
                    start,
                    at: at.max(start),
                });
            }
            if h.video.is_current(&self.source) {
                h.video.retire();
            } else {
                self.source.retire();
            }
        } else {
            self.source.retire();
        }
    }
}

#[derive(Debug, Default)]
struct VideoRate {
    attached_at: Duration,
    source: Weak<VideoSource>,
    previous: Option<(u64, u64)>,
}

impl VideoRate {
    fn attach(&mut self, now: Duration) -> Arc<VideoSource> {
        self.retire();
        self.attached_at = now;
        let source = Arc::<VideoSource>::default();
        self.source = Arc::downgrade(&source);
        self.previous = None;
        source
    }

    fn is_current(&self, candidate: &Arc<VideoSource>) -> bool {
        self.source
            .upgrade()
            .is_some_and(|current| Arc::ptr_eq(&current, candidate))
    }

    fn retire(&mut self) {
        if let Some(source) = self.source.upgrade() {
            source.retire();
        }
        self.source = Weak::new();
        self.previous = None;
    }

    fn rebaseline(&mut self) {
        self.previous = self.source.upgrade().and_then(|s| s.read());
    }

    fn set_enabled(&mut self, enabled: bool) {
        if enabled {
            self.rebaseline();
        } else {
            self.previous = None;
        }
    }

    fn sample(&mut self, seconds: Option<f64>) -> Option<f64> {
        let current = self.source.upgrade().and_then(|s| s.read());
        let previous = std::mem::replace(&mut self.previous, current);
        let ((prev_id, prev_bytes), (curr_id, curr_bytes)) = previous.zip(current)?;
        if prev_id != curr_id {
            return None;
        }
        let delta = curr_bytes.checked_sub(prev_bytes)?;
        rate_mbps(delta, seconds)
    }
}

#[derive(Debug, Default)]
struct PollWake {
    requested: AtomicBool,
    waker: Mutex<Option<Waker>>,
}

impl PollWake {
    fn request(&self) {
        self.requested.store(true, Release);
        let waker = self.waker.lock().unwrap().take();
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    fn clear(&self) {
        self.requested.store(false, Release);
        // Keep a pending reader registered across sampling toggles.
    }
}

#[derive(Debug, Default)]
struct Observation {
    // Zero when disabled. Reject an observation if sampling changed while
    // its reader was fetching the cumulative total outside the lock.
    enable_epoch: AtomicU64,
    snapshot: Mutex<ObservationSnapshot>,
    poll: PollWake,
}

#[derive(Default, Debug, Clone, Copy)]
struct ObservationSnapshot {
    obs_seq: u64,
    value: Option<u64>,
    at_ns: u64,
    frames: Option<u64>,
    errors: Option<u64>,
    underruns: Option<u64>,
}

impl Observation {
    fn store_for_epoch(&self, epoch: u64, value: Option<u64>, at_ns: u64) -> bool {
        let mut snap = self.snapshot.lock().unwrap();
        if epoch == 0 || self.enable_epoch.load(Acquire) != epoch {
            return false;
        }
        snap.obs_seq = snap.obs_seq.wrapping_add(1);
        snap.value = value;
        snap.at_ns = at_ns;
        true
    }

    fn store_audio_stats(&self, epoch: u64, frames: u64, errors: u64) {
        let mut snap = self.snapshot.lock().unwrap();
        if epoch == 0 || self.enable_epoch.load(Acquire) != epoch {
            return;
        }
        snap.frames = Some(frames);
        snap.errors = Some(errors);
    }

    fn store_underruns(&self, epoch: u64, underruns: u64) {
        let mut snap = self.snapshot.lock().unwrap();
        if epoch == 0 || self.enable_epoch.load(Acquire) != epoch {
            return;
        }
        snap.underruns = Some(underruns);
    }

    fn load(&self) -> ObservationSnapshot {
        *self.snapshot.lock().unwrap()
    }

    fn clear_health_counters(&self) {
        let mut snap = self.snapshot.lock().unwrap();
        snap.frames = None;
        snap.errors = None;
        snap.underruns = None;
    }

    fn retire(&self) {
        self.enable_epoch.store(0, Release);
        self.poll.clear();
        *self.snapshot.lock().unwrap() = ObservationSnapshot::default();
    }
}

/// Owned by one audio reader task. Only completed reads or explicit sampler polls
/// provide fresh cumulative totals.
#[derive(Debug, Clone)]
pub struct PayloadCounter {
    obs: Arc<Observation>,
    clock: SessionClock,
    session: Weak<Session>,
}

impl PayloadCounter {
    fn inert() -> Self {
        Self {
            obs: Arc::default(),
            clock: SessionClock::default(),
            session: Weak::new(),
        }
    }

    pub fn observe(&self, bytes: impl FnOnce() -> Option<u64>) {
        let epoch = self.obs.enable_epoch.load(Acquire);
        if epoch != 0 {
            let value = bytes();
            let at_ns = self.clock.now_ns();
            self.obs.store_for_epoch(epoch, value, at_ns);
        }
    }

    /// Record cumulative audio consumer packet and decode-error counts alongside payload bytes.
    pub fn observe_audio_stats(&self, frames: u64, errors: u64) {
        let epoch = self.obs.enable_epoch.load(Acquire);
        if epoch != 0 {
            self.obs.store_audio_stats(epoch, frames, errors);
        }
    }

    /// Record cumulative audio playback sink underruns.
    pub fn observe_underruns(&self, underruns: u64) {
        let epoch = self.obs.enable_epoch.load(Acquire);
        if epoch != 0 {
            self.obs.store_underruns(epoch, underruns);
        }
    }

    /// Record an authoritative total at an explicit publisher `Read::End` boundary.
    pub fn observe_end(&self, bytes: impl FnOnce() -> Option<u64>) {
        self.observe(bytes);
    }

    /// Record a `Read::Gap` discontinuity without forging a zero-bitrate sample.
    pub fn observe_gap(&self) {
        let epoch = self.obs.enable_epoch.load(Acquire);
        if epoch == 0 {
            return;
        }
        let Some(session) = self.session.upgrade() else {
            return;
        };
        let mut h = session.state.lock().unwrap();
        if h.audio.is_current(&self.obs) && self.obs.enable_epoch.load(Acquire) == epoch {
            // The reader may finish or be replaced before the next sampling tick.
            h.audio_gaps = h.audio_gaps.saturating_add(1);
            h.audio.gap_in_window = true;
            h.audio.gaps_in_window = h.audio.gaps_in_window.saturating_add(1);
        }
    }

    /// Wait until the sampler asks an idle audio reader for a fresh cumulative total.
    /// Stays pending while sampling is disabled or packets are arriving normally.
    pub fn poll_requested(&self) -> impl Future<Output = ()> + '_ {
        std::future::poll_fn(|cx| {
            if self.obs.enable_epoch.load(Acquire) != 0
                && self.obs.poll.requested.swap(false, AcqRel)
            {
                return Poll::Ready(());
            }
            {
                let mut slot = self.obs.poll.waker.lock().unwrap();
                match &mut *slot {
                    Some(existing) if existing.will_wake(cx.waker()) => {}
                    slot => *slot = Some(cx.waker().clone()),
                }
            }
            if self.obs.enable_epoch.load(Acquire) != 0
                && self.obs.poll.requested.swap(false, AcqRel)
            {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
    }

    /// Record the final cumulative total when the audio reader exits mid-window
    /// and retire this reader so the next tick does not forge a full-second rate.
    pub fn finish(&self, bytes: impl FnOnce() -> Option<u64>) {
        let epoch = self.obs.enable_epoch.load(Acquire);
        let value = if epoch != 0 { bytes() } else { None };
        if let Some(session) = self.session.upgrade() {
            let mut h = session.state.lock().unwrap();
            if h.enabled
                && !h.closed
                && h.audio.is_current(&self.obs)
                && self.obs.enable_epoch.load(Acquire) == epoch
                && let Some(bytes) = value
            {
                let at = session.clock.now().as_secs_f64();
                let start = h.last_tick.max(h.audio.attached_at).as_secs_f64();
                h.final_audio = Some(FinalPayload {
                    generation: h.audio.generation,
                    bytes,
                    start,
                    at: at.max(start),
                });
            }
            if h.audio.is_current(&self.obs) {
                h.audio.retire();
            } else {
                self.obs.retire();
            }
        } else {
            self.obs.retire();
        }
    }

    #[cfg(test)]
    fn observe_at(&self, at: Duration, bytes: impl FnOnce() -> Option<u64>) {
        let epoch = self.obs.enable_epoch.load(Acquire);
        if epoch != 0 {
            let value = bytes();
            self.obs.store_for_epoch(epoch, value, duration_ns(at));
        }
    }
}

fn next_nonzero(v: u64) -> u64 {
    let next = v.wrapping_add(1);
    if next == 0 { 1 } else { next }
}

#[derive(Debug, Default)]
struct AudioRate {
    attached_at: Duration,
    generation: u64,
    enable_epoch: u64,
    reader: Weak<Observation>,
    seen_seq: u64,
    gap_in_window: bool,
    gaps_in_window: u64,
    previous: Option<u64>,
    previous_frames: Option<u64>,
    previous_errors: Option<u64>,
    previous_underruns: Option<u64>,
}

impl AudioRate {
    fn attach(
        &mut self,
        enabled: bool,
        clock: SessionClock,
        session: Weak<Session>,
    ) -> PayloadCounter {
        self.retire();
        self.attached_at = clock.now();
        self.generation = next_nonzero(self.generation);
        let reader = Arc::<Observation>::default();
        if enabled {
            self.enable_epoch = next_nonzero(self.enable_epoch);
            reader.enable_epoch.store(self.enable_epoch, Release);
        }
        self.reader = Arc::downgrade(&reader);
        self.seen_seq = 0;
        self.gaps_in_window = 0;
        self.previous = None;
        self.previous_frames = None;
        self.previous_errors = None;
        self.previous_underruns = None;
        PayloadCounter {
            obs: reader,
            clock,
            session,
        }
    }

    fn is_current(&self, candidate: &Arc<Observation>) -> bool {
        self.reader
            .upgrade()
            .is_some_and(|current| Arc::ptr_eq(&current, candidate))
    }

    fn active_generation(&self) -> Option<u64> {
        self.reader.upgrade().map(|_| self.generation)
    }

    fn retire(&mut self) {
        if let Some(old) = self.reader.upgrade() {
            old.retire();
        }
        self.reader = Weak::new();
        self.gap_in_window = false;
        self.gaps_in_window = 0;
        self.previous = None;
        self.previous_frames = None;
        self.previous_errors = None;
        self.previous_underruns = None;
    }

    fn set_enabled(&mut self, enabled: bool) {
        self.previous = None;
        self.previous_frames = None;
        self.previous_errors = None;
        self.previous_underruns = None;
        self.gap_in_window = false;
        self.gaps_in_window = 0;
        if let Some(reader) = self.reader.upgrade() {
            if enabled {
                self.enable_epoch = next_nonzero(self.enable_epoch);
                let snap = reader.load();
                self.seen_seq = snap.obs_seq;
                reader.enable_epoch.store(self.enable_epoch, Release);
                // Prompt an idle audio reader to capture an immediate baseline at enable time.
                reader.poll.request();
            } else {
                reader.retire();
            }
        }
    }

    fn reset_after_gap(&mut self) {
        self.previous = None;
        self.previous_frames = None;
        self.previous_errors = None;
        self.previous_underruns = None;
        self.gap_in_window = false;
        self.gaps_in_window = 0;
        if let Some(reader) = self.reader.upgrade() {
            reader.clear_health_counters();
            self.seen_seq = reader.load().obs_seq;
        }
    }

    fn poll_target(&self, now: Duration) -> Option<Arc<Observation>> {
        let reader = self.reader.upgrade()?;
        let snap = reader.load();
        let now_ns = duration_ns(now);
        if snap.obs_seq == self.seen_seq || now_ns.saturating_sub(snap.at_ns) >= AUDIO_POLL_QUIET_NS
        {
            Some(reader)
        } else {
            None
        }
    }

    fn sample_window_health(&mut self) -> (u64, Option<u64>, u64, u64) {
        let gaps = std::mem::take(&mut self.gaps_in_window);
        let Some(reader) = self.reader.upgrade() else {
            self.previous_frames = None;
            self.previous_errors = None;
            self.previous_underruns = None;
            return (gaps, None, 0, 0);
        };
        let snap = reader.load();
        let frames_delta = match (
            std::mem::replace(&mut self.previous_frames, snap.frames),
            snap.frames,
        ) {
            (Some(prev), Some(curr)) => curr.checked_sub(prev),
            _ => None,
        };
        let errors_delta = match (
            std::mem::replace(&mut self.previous_errors, snap.errors),
            snap.errors,
        ) {
            (Some(prev), Some(curr)) => curr.saturating_sub(prev),
            _ => 0,
        };
        let underruns_delta = match (
            std::mem::replace(&mut self.previous_underruns, snap.underruns),
            snap.underruns,
        ) {
            (Some(prev), Some(curr)) => curr.saturating_sub(prev),
            _ => 0,
        };
        (gaps, frames_delta, errors_delta, underruns_delta)
    }

    fn sample(&mut self, seconds: Option<f64>) -> Option<f64> {
        let gap = std::mem::take(&mut self.gap_in_window);
        let Some(reader) = self.reader.upgrade() else {
            self.previous = None;
            return None;
        };
        let snap = reader.load();
        if snap.obs_seq == self.seen_seq {
            // No read or poll completed in this interval: leave a gap and re-baseline on
            // recovery so stale totals are neither reported as zero nor divided by 1s.
            self.previous = None;
            return None;
        }
        self.seen_seq = snap.obs_seq;
        // A first or recovered observation establishes the baseline only.
        let previous = std::mem::replace(&mut self.previous, snap.value)?;
        let delta = snap.value?.checked_sub(previous)?;
        if gap && delta == 0 {
            return None;
        }
        rate_mbps(delta, seconds)
    }
}

fn rate_mbps(bytes: u64, seconds: Option<f64>) -> Option<f64> {
    let seconds = seconds.filter(|&s| s > 0.0 && s.is_finite())?;
    Some(bytes as f64 * 8.0 / seconds / 1_000_000.0)
}

#[derive(Debug)]
struct Decoder {
    generation: u64,
    counts: Arc<Counts>,
    accepted: u64,
    last_sequence: Option<u64>,
}

type WindowObserver = Box<dyn FnMut(WindowEvent) + Send>;

#[derive(Default)]
struct History {
    enabled: bool,
    frozen_at: Option<Duration>,
    closed: bool,
    worker: bool,
    decoder: Option<Decoder>,
    had_decoder: bool,
    baseline: Option<(u64, u64)>,
    video_health_baseline: Option<(u64, u64, u64)>,
    video_gaps_total: u64,
    audio_underruns_total: u64,
    render_state: RenderState,
    render_reported_at: Option<Duration>,
    render_heartbeat_seq: u64,
    last_graded_render_seq: u64,
    video: VideoRate,
    audio: AudioRate,
    last_tick: Duration,
    deadline: Duration,
    samples: VecDeque<Sample>,
    marks: VecDeque<Mark>,
    missed: u64,
    overwritten_marks: u64,
    audio_gaps: u64,
    final_video: Option<FinalPayload>,
    final_audio: Option<FinalPayload>,
    observer: Option<WindowObserver>,
}

impl fmt::Debug for History {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("History")
            .field("enabled", &self.enabled)
            .field("closed", &self.closed)
            .field("samples", &self.samples.len())
            .finish_non_exhaustive()
    }
}

impl History {
    fn frame_counts(&self) -> Option<(u64, u64)> {
        self.decoder
            .as_ref()
            .map(|d| (d.counts.decoded.load(Relaxed), d.accepted))
    }

    fn video_health_counts(&self) -> Option<(u64, u64, u64)> {
        self.decoder.as_ref().map(|d| {
            (
                d.counts.gaps.load(Relaxed),
                d.counts.decode_errors.load(Relaxed),
                d.counts.late.load(Relaxed),
            )
        })
    }

    fn report_render_state_at(&mut self, at: Duration, state: RenderState) {
        self.render_state = state;
        if state == RenderState::Available {
            self.render_reported_at = Some(at);
            self.render_heartbeat_seq = self.render_heartbeat_seq.wrapping_add(1);
        } else {
            self.render_reported_at = None;
        }
    }

    /// Consume foreground visibility evidence for the graded interval `(start, now]`.
    /// Each `Available` heartbeat can authorize at most one graded window and must have
    /// arrived inside the current interval within `FOREGROUND_HEARTBEAT_TTL`.
    fn consume_render_state(&mut self, start: Duration, now: Duration) -> RenderState {
        let state = match self.render_state {
            RenderState::Available => {
                let fresh_for_window = self.render_heartbeat_seq != self.last_graded_render_seq
                    && self.render_reported_at.is_some_and(|at| {
                        at > start && now.saturating_sub(at) < FOREGROUND_HEARTBEAT_TTL
                    });
                if fresh_for_window {
                    RenderState::Available
                } else {
                    RenderState::Background
                }
            }
            other => other,
        };
        self.last_graded_render_seq = self.render_heartbeat_seq;
        state
    }

    fn emit(&mut self, event: WindowEvent) {
        if let Some(observer) = self.observer.as_mut() {
            observer(event);
        }
    }

    fn gap(&mut self, start: Duration, end: Duration) {
        self.point(Sample {
            start: start.as_secs_f64(),
            at: end.as_secs_f64(),
            decoded_fps: None,
            ui_fps: None,
            video_mbps: None,
            audio_mbps: None,
            codec_generation: self.decoder.as_ref().map(|d| d.generation),
            audio_generation: self.audio.active_generation(),
        });
    }

    fn point(&mut self, point: Sample) {
        if self.samples.len() == POINTS {
            self.samples.pop_front();
        }
        self.samples.push_back(point);
    }

    fn prune(&mut self, now: Duration) {
        let oldest = now.saturating_sub(WINDOW).as_secs_f64();
        while self.samples.front().is_some_and(|s| s.start < oldest) {
            self.samples.pop_front();
        }
        while self.marks.front().is_some_and(|m| m.at < oldest) {
            self.marks.pop_front();
        }
    }

    fn mark(&mut self, now: Duration, kind: MarkKind) {
        self.prune(now);
        if self.marks.len() == EVENTS {
            self.marks.pop_front();
            self.overwritten_marks = self.overwritten_marks.saturating_add(1);
        }
        self.marks.push_back(Mark {
            at: now.as_secs_f64(),
            kind,
        });
    }

    fn set_enabled(&mut self, now: Duration, enabled: bool) {
        if let Some(d) = &self.decoder {
            d.counts.enabled.store(enabled, Relaxed);
        }
        self.video.set_enabled(enabled);
        self.audio.set_enabled(enabled);
        self.enabled = enabled;
        if enabled {
            self.frozen_at = None;
            self.final_video = None;
            self.final_audio = None;
            self.prune(now);
            if !self.samples.is_empty() {
                self.gap(now, now);
            }
            self.last_tick = now;
            self.baseline = self.frame_counts();
            self.video_health_baseline = self.video_health_counts();
            self.deadline = now + PERIOD;
        } else {
            self.frozen_at = Some(now);
            self.baseline = None;
            self.video_health_baseline = None;
            self.emit(WindowEvent::Reset(WindowReset::SamplingStopped));
        }
    }

    fn tick(&mut self, now: Duration, interrupted: bool) {
        if !self.enabled || now < self.deadline {
            return;
        }
        let skipped = (now - self.deadline).as_secs();
        // The same observation must end this interval and begin the next. The reader
        // can increment the atomic counter while the sampler holds the history lock.
        let current = self.frame_counts();
        let current_video_health = self.video_health_counts();
        let start = self.last_tick;
        let span = now.checked_sub(start);
        let too_short = span.is_none_or(|d| d < MIN_INTERVAL);
        let elapsed = span
            .filter(|&d| d >= MIN_INTERVAL)
            .map(|d| d.as_secs_f64())
            .filter(|&s| s > 0.0 && s.is_finite());
        self.deadline += Duration::from_secs(skipped + 1);
        // Avoid scheduling an overly short catch-up window after a late tick.
        if self.deadline.saturating_sub(now) < MIN_INTERVAL {
            self.deadline = now + PERIOD;
        }
        if skipped != 0 || interrupted || too_short {
            self.video.rebaseline();
            self.audio.reset_after_gap();
            self.last_graded_render_seq = self.render_heartbeat_seq;
            self.missed = self.missed.saturating_add(skipped);
            // Only the portion inside the visible window can be retained after a long suspend.
            self.gap(start.max(now.saturating_sub(WINDOW)), now);
            self.emit(WindowEvent::Reset(WindowReset::Interrupted));
        } else {
            let (audio_gaps_delta, audio_frames_delta, audio_errors_delta, audio_underruns_delta) =
                self.audio.sample_window_health();
            self.audio_underruns_total = self
                .audio_underruns_total
                .saturating_add(audio_underruns_delta);
            let video_mbps = self.video.sample(elapsed);
            let audio_mbps = self.audio.sample(elapsed);
            let rate = |new: u64, old| {
                let seconds = elapsed?;
                new.checked_sub(old).map(|n| n as f64 / seconds)
            };
            let frames = self.baseline.zip(current);
            let video_decoded_delta = frames.and_then(|((old, _), (new, _))| new.checked_sub(old));
            let video_ui_delta = frames.and_then(|((_, old), (_, new))| new.checked_sub(old));
            let (video_gaps_delta, video_errors_delta, video_late_delta) =
                match self.video_health_baseline.zip(current_video_health) {
                    Some(((old_g, old_e, old_l), (new_g, new_e, new_l))) => (
                        new_g.saturating_sub(old_g),
                        new_e.saturating_sub(old_e),
                        new_l.checked_sub(old_l),
                    ),
                    None => (0, 0, None),
                };
            self.video_gaps_total = self.video_gaps_total.saturating_add(video_gaps_delta);
            let point = Sample {
                start: start.as_secs_f64(),
                at: now.as_secs_f64(),
                decoded_fps: frames.and_then(|((old, _), (new, _))| rate(new, old)),
                ui_fps: frames.and_then(|((_, old), (_, new))| rate(new, old)),
                video_mbps,
                audio_mbps,
                codec_generation: self.decoder.as_ref().map(|d| d.generation),
                audio_generation: self.audio.active_generation(),
            };
            self.point(point);
            let render_state = self.consume_render_state(start, now);
            self.emit(WindowEvent::Window(WindowObservation {
                start,
                end: now,
                interrupted: false,
                codec_generation: point.codec_generation,
                audio_generation: point.audio_generation,
                video_mbps: point.video_mbps,
                audio_mbps: point.audio_mbps,
                decoded_fps: point.decoded_fps,
                ui_fps: point.ui_fps,
                video_decoded_delta,
                video_ui_delta,
                video_gaps_delta,
                video_gaps_total: self.video_gaps_total,
                video_late_delta,
                video_errors_delta,
                audio_gaps_delta,
                audio_gaps_total: self.audio_gaps,
                audio_frames_delta,
                audio_errors_delta,
                audio_underruns_delta,
                audio_underruns_total: self.audio_underruns_total,
                render_state,
            }));
        }
        self.last_tick = now;
        self.baseline = current;
        self.video_health_baseline = current_video_health;
        self.prune(now);
    }
}

#[derive(Debug)]
struct Session {
    generation: u64,
    clock: SessionClock,
    state: Mutex<History>,
    changed: Condvar,
}

impl Session {
    fn now(&self) -> Duration {
        self.clock.now()
    }

    fn close(&self) {
        let mut h = self.state.lock().unwrap();
        h.closed = true;
        h.set_enabled(self.now(), false);
        h.emit(WindowEvent::Reset(WindowReset::SessionEnded));
        h.observer = None;
        h.video.retire();
        h.audio.retire();
        self.changed.notify_one();
    }

    fn run(&self) {
        let mut h = self.state.lock().unwrap();
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let mut suspend_offset = self.now().saturating_sub(self.clock.origin.elapsed());
        let mut polled_deadline: Option<Duration> = None;
        while h.enabled && !h.closed {
            let now = self.now();
            if now >= h.deadline {
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                let interrupted = {
                    // Two clocks distinguish actual suspend from normal scheduling jitter.
                    // Ignore sub-100ms discrepancies between the consecutive clock reads.
                    let offset = now.saturating_sub(self.clock.origin.elapsed());
                    let changed =
                        offset.saturating_sub(suspend_offset) >= Duration::from_millis(100);
                    suspend_offset = offset;
                    changed
                };
                #[cfg(not(any(target_os = "linux", target_os = "macos")))]
                let interrupted = false;
                h.tick(now, interrupted);
                polled_deadline = None;
            } else {
                let remaining = h.deadline - now;
                let timeout =
                    if polled_deadline != Some(h.deadline) && h.audio.reader.strong_count() != 0 {
                        if remaining <= AUDIO_POLL_LEAD {
                            polled_deadline = Some(h.deadline);
                            if let Some(reader) = h.audio.poll_target(now) {
                                reader.poll.request();
                            }
                            remaining
                        } else {
                            remaining - AUDIO_POLL_LEAD
                        }
                    } else {
                        remaining
                    };
                h = self.changed.wait_timeout(h, timeout).unwrap().0;
            }
        }
        h.worker = false;
    }
}

impl PlaybackStats {
    pub fn begin(&self, generation: u64) -> WatchSession {
        let session = Arc::new(Session {
            generation,
            clock: SessionClock::new(),
            state: Mutex::default(),
            changed: Condvar::new(),
        });
        if let Some(old) = self.0.lock().unwrap().replace(session.clone()) {
            old.close();
        }
        WatchSession {
            owner: self.clone(),
            session,
        }
    }

    fn session(&self, generation: u64) -> Option<Arc<Session>> {
        self.0
            .lock()
            .unwrap()
            .as_ref()
            .filter(|s| s.generation == generation)
            .cloned()
    }

    pub fn set_sampling(&self, generation: u64, enabled: bool) {
        let Some(s) = self.session(generation) else {
            return;
        };
        let mut h = s.state.lock().unwrap();
        if h.closed || h.enabled == enabled {
            return;
        }
        h.set_enabled(s.now(), enabled);
        if enabled && !h.worker {
            let worker = s.clone();
            h.worker = std::thread::Builder::new()
                .name("playback-stats".into())
                .spawn(move || worker.run())
                .is_ok();
            if !h.worker {
                h.set_enabled(s.now(), false);
            }
        }
        s.changed.notify_one();
    }

    pub fn accepted(&self, view_generation: u64, codec_generation: u64, sequence: u64) {
        let Some(s) = self.session(view_generation) else {
            return;
        };
        let mut h = s.state.lock().unwrap();
        let enabled = h.enabled;
        if let Some(d) = h.decoder.as_mut()
            && d.generation == codec_generation
            && d.last_sequence.is_none_or(|last| sequence > last)
        {
            d.last_sequence = Some(sequence);
            if enabled {
                d.accepted = d.accepted.wrapping_add(1);
            }
        }
    }

    /// Report the watch surface visibility observed by the player UI.
    pub fn report_render_state(&self, generation: u64, state: RenderState) {
        let Some(s) = self.session(generation) else {
            return;
        };
        let mut h = s.state.lock().unwrap();
        if h.closed {
            return;
        }
        h.report_render_state_at(s.now(), state);
    }

    pub fn mark(&self, generation: u64) {
        let Some(s) = self.session(generation) else {
            return;
        };
        let mut h = s.state.lock().unwrap();
        if h.enabled {
            h.mark(s.now(), MarkKind::User);
        }
    }

    pub fn is_sampling(&self, generation: u64) -> bool {
        self.session(generation)
            .is_some_and(|s| s.state.lock().unwrap().enabled)
    }

    pub fn snapshot(&self, generation: u64) -> Option<StatsSnapshot> {
        let s = self.session(generation)?;
        let mut h = s.state.lock().unwrap();
        if h.closed {
            return None;
        }
        let now = h.frozen_at.unwrap_or_else(|| s.now());
        h.prune(now);
        Some(StatsSnapshot {
            generation,
            enabled: h.enabled,
            now: now.as_secs_f64(),
            samples: h.samples.iter().copied().collect(),
            marks: h.marks.iter().copied().collect(),
            missed: h.missed,
            overwritten_marks: h.overwritten_marks,
            audio_gaps: h.audio_gaps,
            final_video: h.final_video,
            final_audio: h.final_audio,
        })
    }
}

impl WatchSession {
    pub fn generation(&self) -> u64 {
        self.session.generation
    }

    /// Attach a synchronous observer invoked on every completed 1-second window or reset.
    pub fn set_window_observer(&self, observer: impl FnMut(WindowEvent) + Send + 'static) {
        let mut h = self.session.state.lock().unwrap();
        if !h.closed {
            h.observer = Some(Box::new(observer));
        }
    }

    /// Record late video frames discarded by the playback scheduler in the active decoder.
    pub fn late(&self, count: u64) {
        if count == 0 {
            return;
        }
        let h = self.session.state.lock().unwrap();
        if h.enabled
            && let Some(d) = h.decoder.as_ref()
        {
            d.counts.late.fetch_add(count, Relaxed);
        }
    }

    pub fn audio(&self) -> PayloadCounter {
        let mut h = self.session.state.lock().unwrap();
        if h.closed {
            return PayloadCounter::inert();
        }
        let replaced = h.audio.active_generation().is_some();
        let enabled = h.enabled;
        h.final_audio = None;
        let counter = h
            .audio
            .attach(enabled, self.session.clock, Arc::downgrade(&self.session));
        if replaced {
            h.emit(WindowEvent::Reset(WindowReset::TrackReplaced));
        }
        if enabled {
            self.session.changed.notify_one();
        }
        counter
    }

    pub fn decoder(&self, codec_generation: u64) -> DecoderCounter {
        let counts = Arc::<Counts>::default();
        let decoder = Decoder {
            generation: codec_generation,
            counts: counts.clone(),
            accepted: 0,
            last_sequence: None,
        };
        let mut h = self.session.state.lock().unwrap();
        if h.closed {
            return DecoderCounter {
                counts,
                source: Arc::new(VideoSource::retired()),
                session: Weak::new(),
            };
        }
        h.final_video = None;
        self.replace_decoder(&mut h, Some(decoder));
        DecoderCounter {
            counts,
            source: h.video.attach(self.session.now()),
            session: Arc::downgrade(&self.session),
        }
    }

    pub fn clear_decoder(&self) {
        let mut h = self.session.state.lock().unwrap();
        self.replace_decoder(&mut h, None);
    }

    fn replace_decoder(&self, h: &mut History, decoder: Option<Decoder>) {
        if h.closed || (decoder.is_none() && h.decoder.is_none()) {
            return;
        }
        let had_active_decoder = h.decoder.is_some();
        if let Some(old) = &h.decoder {
            old.counts.enabled.store(false, Relaxed);
        }
        if let Some(new) = &decoder {
            new.counts.enabled.store(h.enabled, Relaxed);
        }
        let rebuilt = decoder.is_some() && h.had_decoder;
        h.had_decoder |= decoder.is_some();
        h.decoder = decoder;
        h.video.retire();
        // A new video decoder must not restart the audio measurement window.
        h.baseline = None;
        h.video_health_baseline = None;
        if had_active_decoder {
            h.emit(WindowEvent::Reset(WindowReset::TrackReplaced));
        }
        if h.enabled && rebuilt {
            h.mark(self.session.now(), MarkKind::DecoderChanged);
        }
    }
}

impl Drop for WatchSession {
    fn drop(&mut self) {
        let mut current = self.owner.0.lock().unwrap();
        if current
            .as_ref()
            .is_some_and(|s| Arc::ptr_eq(s, &self.session))
        {
            current.take();
        }
        self.session.close();
    }
}

#[cfg(test)]
mod tests;
