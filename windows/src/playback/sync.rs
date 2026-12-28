//! Estimated audio position and bounded video presentation. No device-clock claims.

use crate::nearby_timing::{Decision, Timeline};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

use tokio::sync::watch;

// Scheduling safety bounds, independent of the subscription freshness budget.
const MAX_VIDEO_FRAMES: usize = 8;
const MAX_VIDEO_RESIDENCE: Duration = Duration::from_millis(250);
const VIDEO_LATE_LIMIT: Duration = Duration::from_millis(100);
const VIDEO_EARLY_TOLERANCE: Duration = Duration::from_millis(2);
const MAX_CLOCK_AGE: Duration = Duration::from_millis(250);
const MAX_AUDIO_PTS_GAP: Duration = Duration::from_millis(250);

#[derive(Default)]
pub(super) struct AudioTimeline {
    previous: Option<(Duration, Duration)>,
    discontinuous: bool,
}

impl AudioTimeline {
    /// Returns true once on an observable regression or large media-time jump.
    pub(super) fn observe(&mut self, pts: Duration, duration: Duration) -> bool {
        let broken = self
            .previous
            .is_some_and(|(start, end)| pts < start || pts.saturating_sub(end) > MAX_AUDIO_PTS_GAP);
        self.previous = Some((pts, pts.saturating_add(duration)));
        let first = broken && !self.discontinuous;
        self.discontinuous |= broken;
        first
    }

    /// A forward hole cannot share a PCM queue with the previous media span.
    pub(super) fn needs_drain(&self, pts: Duration, rounding: Duration) -> bool {
        self.is_continuous()
            && self
                .previous
                .is_some_and(|(_, end)| pts.saturating_sub(end) > rounding)
    }

    pub(super) fn is_continuous(&self) -> bool {
        !self.discontinuous
    }
}

#[derive(Default)]
pub(super) struct AudioOutputTrust {
    dropped: bool,
    accepted_any: bool,
}

impl AudioOutputTrust {
    pub(super) fn observe(
        &mut self,
        buffered_before: Duration,
        accepted_sample_frames: usize,
        dropped_sample_frames: usize,
    ) -> bool {
        self.accepted_any |= accepted_sample_frames > 0;
        if dropped_sample_frames > 0 {
            // Before the first accepted PCM, a new sink only contains startup
            // padding. OutputNotReady cannot splice two media spans together.
            self.dropped |= self.accepted_any;
            return false;
        }
        if accepted_sample_frames == 0 {
            return false;
        }
        if self.dropped {
            if !buffered_before.is_zero() {
                return false;
            }
            self.dropped = false;
        }
        true
    }
}

pub(super) fn accepted_pcm_end(start: Duration, frames: usize, sample_rate: u32) -> Duration {
    let micros = (frames as u128)
        .saturating_mul(1_000_000)
        .checked_div(u128::from(sample_rate))
        .unwrap_or_default();
    start.saturating_add(Duration::from_micros(
        micros.min(u128::from(u64::MAX)) as u64
    ))
}

#[derive(Clone, Copy, Debug)]
pub(super) struct AudioAnchor {
    position: Duration,
    end: Duration,
    observed: Instant,
}

impl AudioAnchor {
    pub(super) fn new(end: Duration, buffered: Duration, observed: Instant) -> Option<Self> {
        // Empty or implausibly large queues cannot provide a useful live clock.
        if buffered.is_zero() || buffered > Duration::from_secs(1) || buffered > end {
            return None;
        }
        Some(Self {
            position: end - buffered,
            end,
            observed,
        })
    }

    fn position_at(self, now: Instant) -> Option<Duration> {
        let elapsed = now.saturating_duration_since(self.observed);
        let position = self.position.saturating_add(elapsed);
        (elapsed < MAX_CLOCK_AGE && position < self.end).then_some(position)
    }

    fn expires(self) -> Instant {
        self.observed + MAX_CLOCK_AGE.min(self.end - self.position)
    }
}

/// A channel belongs to exactly one audio task, including its cancellation path.
pub(super) struct AudioClockWriter(watch::Sender<Option<AudioAnchor>>);

pub(super) struct AudioClockReader {
    receiver: watch::Receiver<Option<AudioAnchor>>,
    closed: bool,
}

pub(super) fn audio_clock() -> (AudioClockWriter, AudioClockReader) {
    let (sender, receiver) = watch::channel(None);
    (
        AudioClockWriter(sender),
        AudioClockReader {
            receiver,
            closed: false,
        },
    )
}

impl AudioClockWriter {
    pub(super) fn update(&self, anchor: Option<AudioAnchor>) {
        self.0.send_replace(anchor);
    }

    pub(super) fn observe_source(
        &self,
        timeline: &mut AudioTimeline,
        pts: Duration,
        duration: Duration,
    ) -> bool {
        let broken = timeline.observe(pts, duration);
        if broken {
            self.update(None);
        }
        broken
    }
}

impl Drop for AudioClockWriter {
    fn drop(&mut self) {
        self.0.send_replace(None);
    }
}

impl AudioClockReader {
    pub(super) fn anchor(&self) -> Option<AudioAnchor> {
        *self.receiver.borrow()
    }

    pub(super) async fn changed(&mut self) {
        if self.closed {
            std::future::pending::<()>().await;
        }
        if self.receiver.changed().await.is_err() {
            self.closed = true;
        }
    }
}

struct Queued<T> {
    pts: Duration,
    inserted: Instant,
    value: T,
}

#[derive(Default, Debug)]
pub(super) struct Stats {
    pub(super) selected: u64,
    pub(super) late: u64,
    pub(super) superseded: u64,
    pub(super) capacity: u64,
    pub(super) expired: u64,
    pub(super) nonmonotonic: u64,
    pub(super) resets: u64,
    pub(super) peak_queue: usize,
}

pub(super) struct VideoScheduler<T> {
    pub(super) lower: Timeline,
    queue: VecDeque<Queued<T>>,
    last_presented: Option<Duration>,
    stats: Stats,
}

impl<T> Default for VideoScheduler<T> {
    fn default() -> Self {
        Self {
            lower: Timeline::default(),
            queue: VecDeque::new(),
            last_presented: None,
            stats: Stats::default(),
        }
    }
}

pub(super) struct Advance<T> {
    pub(super) frame: Option<T>,
    pub(super) deadline: Option<Instant>,
    pub(super) audio_master: bool,
    pub(super) delta_us: Option<i128>,
    pub(super) late_drops: u64,
}

fn video_deadline(
    pts: Duration,
    received: Instant,
    audio: Duration,
    anchor: AudioAnchor,
    now: Instant,
) -> Instant {
    let limit = (received + MAX_VIDEO_RESIDENCE).min(anchor.expires());
    let delay = pts.saturating_sub(audio.saturating_add(VIDEO_EARLY_TOLERANCE));
    now + delay.min(limit.saturating_duration_since(now))
}

impl<T> VideoScheduler<T> {
    pub(super) fn push(&mut self, pts: Duration, value: T, now: Instant) {
        if self.last_presented.is_some_and(|last| pts <= last)
            || self.queue.back().is_some_and(|last| pts <= last.pts)
        {
            self.stats.nonmonotonic += 1;
            return;
        }
        while self.queue.front().is_some_and(|first| {
            self.queue.len() >= MAX_VIDEO_FRAMES
                || pts.saturating_sub(first.pts) > MAX_VIDEO_RESIDENCE
        }) {
            self.queue.pop_front();
            self.stats.capacity += 1;
        }
        self.queue.push_back(Queued {
            pts,
            inserted: now,
            value,
        });
        self.stats.peak_queue = self.stats.peak_queue.max(self.queue.len());
    }

    pub(super) fn discard_original(&mut self) {
        self.queue.clear();
    }

    pub(super) fn reset(&mut self) {
        self.lower = Timeline::default();
        self.queue.clear();
        self.last_presented = None;
        self.stats.resets += 1;
    }

    pub(super) fn take_stats(&mut self) -> Stats {
        std::mem::take(&mut self.stats)
    }

    pub(super) fn advance(&mut self, anchor: Option<AudioAnchor>, now: Instant) -> Advance<T> {
        let audio = anchor.and_then(|clock| clock.position_at(now));
        let mut due = None;
        let mut late_drops = 0u64;
        while let Some(front) = self.queue.front() {
            if now.saturating_duration_since(front.inserted) >= MAX_VIDEO_RESIDENCE {
                self.queue.pop_front();
                self.stats.expired += 1;
                continue;
            }
            if let Some(audio) = audio {
                if audio.saturating_sub(front.pts) > VIDEO_LATE_LIMIT {
                    self.queue.pop_front();
                    self.stats.late += 1;
                    late_drops += 1;
                    continue;
                }
                if front.pts > audio.saturating_add(VIDEO_EARLY_TOLERANCE) {
                    break;
                }
            }
            if due.is_some() {
                self.stats.superseded += 1;
            }
            due = self.queue.pop_front();
        }
        let delta_us = due.as_ref().and_then(|frame| {
            audio.map(|audio| frame.pts.as_micros() as i128 - audio.as_micros() as i128)
        });
        if let Some(frame) = &due {
            self.last_presented = Some(frame.pts);
            self.stats.selected += 1;
        }
        let deadline = self.queue.front().and_then(|next| {
            audio
                .zip(anchor)
                .map(|(audio, anchor)| video_deadline(next.pts, next.inserted, audio, anchor, now))
        });
        let deadline = self.lower.advance(deadline, |pts, received| {
            if now.saturating_duration_since(received) >= MAX_VIDEO_RESIDENCE {
                return Decision::Skip;
            }
            let Some((audio, anchor)) = audio.zip(anchor) else {
                return Decision::Present;
            };
            if audio.saturating_sub(pts) > VIDEO_LATE_LIMIT {
                return Decision::Skip;
            }
            if pts <= audio.saturating_add(VIDEO_EARLY_TOLERANCE) {
                return Decision::Present;
            }
            Decision::Wait(video_deadline(pts, received, audio, anchor, now))
        });
        Advance {
            frame: due.map(|frame| frame.value),
            deadline,
            audio_master: audio.is_some(),
            delta_us,
            late_drops,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    fn clock(now: Instant) -> Option<AudioAnchor> {
        AudioAnchor::new(ms(1_100), ms(100), now)
    }

    #[tokio::test]
    async fn nearby_waits_on_the_original_clock_without_delaying_primary_video() {
        let wall = Instant::now();
        let mut video = VideoScheduler::default();
        let lower = video.lower.clock();
        video.push(ms(1_010), 1, wall);
        let audio = clock(wall);
        let (sent, mut shown) = tokio::sync::oneshot::channel();
        let read = lower.schedule(ms(1_040), move || sent.send(()).unwrap());
        let play = async {
            video.lower.changed().await;
            assert_eq!(video.advance(audio, wall).deadline, Some(wall + ms(8)));
            let first = video.advance(audio, wall + ms(10));
            assert_eq!(first.frame, Some(1));
            assert_eq!(first.deadline, Some(wall + ms(38)));
            assert!(shown.try_recv().is_err());
            let next = video.advance(audio, wall + ms(40));
            assert!(next.frame.is_none());
            assert!(next.deadline.is_none());
            assert_eq!(shown.try_recv(), Ok(()));
        };
        tokio::join!(read, play);
        video.reset();
        lower.closed().await;
    }

    #[tokio::test]
    async fn late_nearby_picture_does_not_pollute_primary_stats() {
        let wall = Instant::now();
        let mut video = VideoScheduler::<()>::default();
        let lower = video.lower.clock();
        let read = lower.schedule(ms(899), || panic!("late frame presented"));
        let play = async {
            video.lower.changed().await;
            assert!(video.advance(clock(wall), wall).deadline.is_none());
            assert_eq!(video.take_stats().late, 0);
        };
        tokio::join!(read, play);
    }

    #[test]
    fn initial_output_not_ready_does_not_permanently_disable_a_new_sink_clock() {
        let mut output = AudioOutputTrust::default();
        assert!(!output.observe(Duration::ZERO, 0, 960));
        assert!(!output.observe(Duration::ZERO, 0, 960));
        // Only startup padding exists; no earlier accepted PCM can span a gap.
        assert!(output.observe(ms(50), 960, 0));
        // A later partial write is different: it leaves accepted PCM in the queue.
        assert!(!output.observe(ms(60), 480, 480));
        assert!(!output.observe(ms(60), 960, 0));
    }

    #[test]
    fn forward_holes_require_a_new_span_and_can_recover_in_one_playback() {
        let now = Instant::now();
        let rounding = Duration::from_micros(1_002);
        let (writer, reader) = audio_clock();
        let mut timeline = AudioTimeline::default();
        let mut scheduler = VideoScheduler::default();
        for start in [1_000, 1_250, 2_000, 2_170] {
            if start != 1_000 {
                assert!(timeline.needs_drain(ms(start), rounding));
                writer.update(None);
                assert!(reader.anchor().is_none());
                // The owner resets only after awaiting the previous Sink's drain.
                timeline = AudioTimeline::default();
            }
            assert!(!writer.observe_source(&mut timeline, ms(start), ms(20)));
            writer.update(AudioAnchor::new(ms(start + 20), ms(20), now));
            scheduler.push(ms(start), start, now);
            let ready = scheduler.advance(reader.anchor(), now);
            assert!(ready.audio_master);
            assert_eq!(ready.frame, Some(start));
        }
        assert_eq!(scheduler.take_stats().late, 0);
    }

    #[test]
    fn timestamp_rounding_does_not_drain_but_a_lost_short_packet_does() {
        let mut timeline = AudioTimeline::default();
        timeline.observe(ms(1_000), Duration::from_micros(23_219));
        let rounding = Duration::from_micros(1_002);
        assert!(!timeline.needs_drain(Duration::from_micros(1_024_000), rounding));
        assert!(timeline.needs_drain(Duration::from_micros(1_025_719), rounding));
        // A backward epoch is not a recoverable forward gap.
        assert!(!timeline.needs_drain(ms(900), rounding));
        timeline.observe(ms(900), ms(20));
        assert!(!timeline.needs_drain(ms(2_000), rounding));
        assert!(!timeline.is_continuous());
    }

    #[test]
    fn audio_pts_regression_or_large_gap_invalidates_only_that_timeline() {
        for next in [ms(900), ms(2_000)] {
            let mut timeline = AudioTimeline::default();
            assert!(!timeline.observe(ms(1_000), ms(10)));
            assert!(timeline.observe(next, ms(10)));
            assert!(!timeline.is_continuous());
            assert!(!timeline.observe(next + ms(10), ms(10)));
            assert!(AudioTimeline::default().is_continuous());
        }
    }

    #[test]
    fn output_drop_uses_video_fallback_until_the_sink_drains() {
        let mut output = AudioOutputTrust::default();
        assert!(output.observe(ms(20), 480, 0));
        assert!(!output.observe(ms(30), 240, 240));
        assert!(!output.observe(ms(20), 0, 480));
        assert!(!output.observe(ms(10), 480, 0));
        assert!(output.observe(Duration::ZERO, 480, 0));
    }

    #[test]
    fn partial_write_anchors_at_the_last_accepted_pcm_frame() {
        let start = ms(1_000);
        assert_eq!(accepted_pcm_end(start, 480, 48_000), ms(1_010));
        assert_eq!(accepted_pcm_end(start, 240, 48_000), ms(1_005));
        assert_eq!(accepted_pcm_end(start, 0, 48_000), start);
    }

    #[test]
    fn source_timeline_observes_zero_accepted_frames() {
        let mut timeline = AudioTimeline::default();
        let (writer, _) = audio_clock();
        let mut output = AudioOutputTrust::default();
        for index in 0..20 {
            assert!(!writer.observe_source(&mut timeline, ms(index * 20), ms(20)));
            assert!(!output.observe(Duration::ZERO, 0, 960));
        }
        assert!(timeline.is_continuous());
        assert!(!writer.observe_source(&mut timeline, ms(400), ms(20)));

        let mut regressed = AudioTimeline::default();
        assert!(!regressed.observe(ms(1_000), ms(20)));
        assert!(regressed.observe(ms(900), ms(20)));
        assert!(!regressed.is_continuous());
    }

    #[test]
    fn zero_accepted_frame_with_real_pts_regression_revokes_the_audio_anchor() {
        let now = Instant::now();
        let (writer, reader) = audio_clock();
        writer.update(AudioAnchor::new(ms(1_100), ms(100), now));
        assert!(reader.anchor().is_some());

        let mut timeline = AudioTimeline::default();
        assert!(!writer.observe_source(&mut timeline, ms(1_000), ms(20)));
        assert!(writer.observe_source(&mut timeline, ms(900), ms(20)));
        assert!(reader.anchor().is_none());
    }

    #[test]
    fn early_waits_and_on_time_presents() {
        let now = Instant::now();
        let mut scheduler = VideoScheduler::default();
        scheduler.push(ms(1_020), 1, now);
        let early = scheduler.advance(clock(now), now);
        assert_eq!(early.frame, None);
        assert_eq!(early.deadline, Some(now + ms(18)));
        let due = scheduler.advance(clock(now), now + ms(18));
        assert_eq!(due.frame, Some(1));
        assert_eq!(due.delta_us, Some(2_000));
    }

    #[test]
    fn extreme_future_pts_cannot_overflow_or_outlive_the_safety_deadline() {
        let now = Instant::now();
        for elapsed in [Duration::ZERO, ms(220)] {
            let mut scheduler = VideoScheduler::default();
            scheduler.push(Duration::MAX, 1, now);
            let at = now + elapsed;
            let anchor = clock(at);
            let next = scheduler.advance(anchor, at);
            assert_eq!(next.frame, None);
            assert_eq!(
                next.deadline,
                Some((at + ms(100)).min(now + MAX_VIDEO_RESIDENCE))
            );
        }
    }

    #[test]
    fn late_frames_drop_and_only_latest_due_is_presented() {
        let now = Instant::now();
        let mut scheduler = VideoScheduler::default();
        scheduler.push(ms(850), 1, now);
        scheduler.push(ms(980), 2, now);
        scheduler.push(ms(1_000), 3, now);
        assert_eq!(scheduler.advance(clock(now), now).frame, Some(3));
        let stats = scheduler.take_stats();
        assert_eq!(stats.late, 1);
        assert_eq!(stats.superseded, 1);
    }

    #[test]
    fn queue_is_bounded_by_count_pts_span_and_wall_residence() {
        let now = Instant::now();
        let mut scheduler = VideoScheduler::default();
        for frame in 0..20 {
            scheduler.push(ms(1_020 + frame), frame, now);
        }
        assert_eq!(scheduler.queue.len(), MAX_VIDEO_FRAMES);
        scheduler.push(ms(2_000), 20, now);
        assert_eq!(scheduler.queue.len(), 1);
        assert_eq!(scheduler.advance(clock(now), now).frame, None);
        assert_eq!(
            scheduler.advance(None, now + MAX_VIDEO_RESIDENCE).frame,
            None
        );
        assert!(scheduler.queue.is_empty());
        assert!(scheduler.take_stats().expired > 0);
    }

    #[test]
    fn absent_failed_and_exhausted_audio_never_hold_video() {
        let now = Instant::now();
        for anchor in [None, clock(now)] {
            let mut scheduler = VideoScheduler::default();
            scheduler.push(ms(1_200), 1, now);
            let next = scheduler.advance(anchor, now + ms(100));
            assert_eq!(next.frame, Some(1));
            assert!(!next.audio_master);
            assert_eq!(next.deadline, None);
        }
        assert!(AudioAnchor::new(ms(1_100), Duration::ZERO, now).is_none());
        assert!(AudioAnchor::new(ms(100), ms(200), now).is_none());
    }

    #[test]
    fn latest_mode_does_not_anchor_to_first_video_pts() {
        let now = Instant::now();
        let mut scheduler = VideoScheduler::default();
        scheduler.push(ms(1_000), 1, now);
        assert_eq!(scheduler.advance(None, now).frame, Some(1));
        scheduler.push(ms(50_000), 2, now);
        assert_eq!(scheduler.advance(None, now).frame, Some(2));
    }

    #[test]
    fn reset_removes_old_generation_and_accepts_new_pts_epoch() {
        let now = Instant::now();
        let mut scheduler = VideoScheduler::default();
        scheduler.push(ms(1_050), "old", now);
        scheduler.reset();
        scheduler.push(ms(10), "new", now);
        assert_eq!(scheduler.advance(None, now).frame, Some("new"));
        scheduler.push(ms(9), "stale", now);
        assert_eq!(scheduler.advance(None, now).frame, None);
        assert_eq!(scheduler.take_stats().nonmonotonic, 1);
    }

    #[tokio::test]
    async fn audio_clock_loss_keeps_pending_video_and_its_high_water_mark() {
        for ended in [false, true] {
            let now = Instant::now();
            let (writer, mut reader) = audio_clock();
            writer.update(clock(now));
            reader.changed().await;
            let mut scheduler = VideoScheduler::default();
            scheduler.push(ms(1_000), "first", now);
            assert_eq!(scheduler.advance(reader.anchor(), now).frame, Some("first"));
            scheduler.push(ms(1_020), "last", now);
            assert_eq!(scheduler.advance(reader.anchor(), now).frame, None);
            if ended {
                drop(writer);
            } else {
                writer.update(None);
            }
            reader.changed().await;
            let next = scheduler.advance(reader.anchor(), now);
            assert!(!next.audio_master);
            assert_eq!(next.frame, Some("last"));
            scheduler.push(ms(1_010), "old", now);
            assert_eq!(scheduler.advance(None, now).frame, None);
            let stats = scheduler.take_stats();
            assert_eq!(stats.resets, 0);
            assert_eq!(stats.nonmonotonic, 1);
        }
    }

    #[test]
    fn continuous_audio_handover_and_recovery_preserve_video_progress() {
        let now = Instant::now();
        let mut scheduler = VideoScheduler::default();
        scheduler.push(ms(980), 0, now);
        assert_eq!(scheduler.advance(None, now).frame, Some(0));
        for index in 0..6 {
            let at = now + ms(index * 20);
            let pts = ms(1_000 + index * 20);
            scheduler.push(pts, index + 1, at);
            // An unavailable estimate falls back to latest, then audio can take over again.
            let anchor = if index == 2 {
                None
            } else {
                AudioAnchor::new(pts + ms(100), ms(100), at)
            };
            assert_eq!(scheduler.advance(anchor, at).frame, Some(index + 1));
        }
        assert_eq!(scheduler.take_stats().late, 0);
    }

    #[test]
    fn late_drops_are_reported_immediately_on_advance() {
        let now = Instant::now();
        let mut scheduler = VideoScheduler::default();
        // Audio is at 1_000 ms (1_100 - 100); a frame at 800 ms exceeds VIDEO_LATE_LIMIT.
        scheduler.push(ms(800), "late", now);
        scheduler.push(ms(1_000), "on-time", now);
        let advance = scheduler.advance(clock(now), now);
        assert_eq!(advance.late_drops, 1);
        assert_eq!(advance.frame, Some("on-time"));
        assert_eq!(scheduler.take_stats().late, 1);
    }

    #[tokio::test]
    async fn old_audio_task_cannot_update_or_clear_replacement_clock() {
        let now = Instant::now();
        let (old, mut old_reader) = audio_clock();
        let (current, current_reader) = audio_clock();
        current.update(clock(now));
        old.update(clock(now));
        drop(old);
        old_reader.changed().await;
        assert!(old_reader.anchor().is_none());
        assert!(current_reader.anchor().is_some());
        drop(current);
        assert!(current_reader.anchor().is_none());
    }
}
