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
const POINTS: usize = 61;
const EVENTS: usize = 64;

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
                let start = h.last_tick.as_secs_f64();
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
    source: Weak<VideoSource>,
    previous: Option<(u64, u64)>,
}

impl VideoRate {
    fn attach(&mut self) -> Arc<VideoSource> {
        self.retire();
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
    gaps: u64,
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

    fn record_gap(&self) {
        let epoch = self.enable_epoch.load(Acquire);
        if epoch != 0 {
            let mut snap = self.snapshot.lock().unwrap();
            if self.enable_epoch.load(Acquire) == epoch {
                snap.gaps = snap.gaps.saturating_add(1);
            }
        }
    }

    fn load(&self) -> ObservationSnapshot {
        *self.snapshot.lock().unwrap()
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

    /// Record an authoritative total at an explicit publisher `Read::End` boundary.
    pub fn observe_end(&self, bytes: impl FnOnce() -> Option<u64>) {
        self.observe(bytes);
    }

    /// Record a `Read::Gap` discontinuity without forging a zero-bitrate sample.
    pub fn observe_gap(&self) {
        self.obs.record_gap();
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
                let start = h.last_tick.as_secs_f64();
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
    generation: u64,
    enable_epoch: u64,
    reader: Weak<Observation>,
    seen_seq: u64,
    seen_gaps: u64,
    previous: Option<u64>,
}

impl AudioRate {
    fn attach(
        &mut self,
        enabled: bool,
        clock: SessionClock,
        session: Weak<Session>,
    ) -> PayloadCounter {
        self.retire();
        self.generation = next_nonzero(self.generation);
        let reader = Arc::<Observation>::default();
        if enabled {
            self.enable_epoch = next_nonzero(self.enable_epoch);
            reader.enable_epoch.store(self.enable_epoch, Release);
        }
        self.reader = Arc::downgrade(&reader);
        self.seen_seq = 0;
        self.seen_gaps = 0;
        self.previous = None;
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
        self.previous = None;
    }

    fn set_enabled(&mut self, enabled: bool) {
        self.previous = None;
        if let Some(reader) = self.reader.upgrade() {
            if enabled {
                self.enable_epoch = next_nonzero(self.enable_epoch);
                let snap = reader.load();
                self.seen_seq = snap.obs_seq;
                self.seen_gaps = snap.gaps;
                reader.enable_epoch.store(self.enable_epoch, Release);
                // Prompt an idle audio reader to capture an immediate baseline at enable time.
                reader.poll.request();
            } else {
                reader.retire();
            }
        }
    }

    fn reset_after_gap(&mut self) -> u64 {
        self.previous = None;
        let Some(reader) = self.reader.upgrade() else {
            return 0;
        };
        let snap = reader.load();
        self.seen_seq = snap.obs_seq;
        let new_gaps = snap.gaps.saturating_sub(self.seen_gaps);
        self.seen_gaps = snap.gaps;
        new_gaps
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

    fn sample(&mut self, seconds: Option<f64>) -> (Option<f64>, u64) {
        let Some(reader) = self.reader.upgrade() else {
            self.previous = None;
            return (None, 0);
        };
        let snap = reader.load();
        let new_gaps = snap.gaps.saturating_sub(self.seen_gaps);
        self.seen_gaps = snap.gaps;

        if snap.obs_seq == self.seen_seq {
            // No read or poll completed in this interval: leave a gap and re-baseline on
            // recovery so stale totals are neither reported as zero nor divided by 1s.
            self.previous = None;
            return (None, new_gaps);
        }
        self.seen_seq = snap.obs_seq;
        let current = snap.value;
        let previous = std::mem::replace(&mut self.previous, current);

        let Some(curr) = current else {
            return (None, new_gaps);
        };
        if let Some(prev) = previous {
            let Some(delta) = curr.checked_sub(prev) else {
                return (None, new_gaps);
            };
            if new_gaps > 0 && delta == 0 {
                return (None, new_gaps);
            }
            return (rate_mbps(delta, seconds), new_gaps);
        }

        // A first or recovered observation establishes the baseline only.
        (None, new_gaps)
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

#[derive(Debug, Default)]
struct History {
    enabled: bool,
    frozen_at: Option<Duration>,
    closed: bool,
    worker: bool,
    decoder: Option<Decoder>,
    had_decoder: bool,
    baseline: Option<(u64, u64)>,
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
}

impl History {
    fn frame_counts(&self) -> Option<(u64, u64)> {
        self.decoder
            .as_ref()
            .map(|d| (d.counts.decoded.load(Relaxed), d.accepted))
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
            self.deadline = now + PERIOD;
        } else {
            self.frozen_at = Some(now);
            self.baseline = None;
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
            let new_gaps = self.audio.reset_after_gap();
            self.audio_gaps = self.audio_gaps.saturating_add(new_gaps);
            self.missed = self.missed.saturating_add(skipped);
            // Only the portion inside the visible window can be retained after a long suspend.
            self.gap(start.max(now.saturating_sub(WINDOW)), now);
        } else {
            let video_mbps = self.video.sample(elapsed);
            let (audio_mbps, new_gaps) = self.audio.sample(elapsed);
            self.audio_gaps = self.audio_gaps.saturating_add(new_gaps);
            let rate = |new: u64, old| {
                let seconds = elapsed?;
                new.checked_sub(old).map(|n| n as f64 / seconds)
            };
            let frames = self.baseline.zip(current);
            self.point(Sample {
                start: start.as_secs_f64(),
                at: now.as_secs_f64(),
                decoded_fps: frames.and_then(|((old, _), (new, _))| rate(new, old)),
                ui_fps: frames.and_then(|((_, old), (_, new))| rate(new, old)),
                video_mbps,
                audio_mbps,
                codec_generation: self.decoder.as_ref().map(|d| d.generation),
                audio_generation: self.audio.active_generation(),
            });
        }
        self.last_tick = now;
        self.baseline = current;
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

    pub fn audio(&self) -> PayloadCounter {
        let mut h = self.session.state.lock().unwrap();
        if h.closed {
            return PayloadCounter::inert();
        }
        let enabled = h.enabled;
        h.final_audio = None;
        let counter = h
            .audio
            .attach(enabled, self.session.clock, Arc::downgrade(&self.session));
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
            source: h.video.attach(),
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
