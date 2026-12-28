//! Media clock ownership and bounded video presentation scheduling.

use crate::nearby_timing::{Decision, Timeline};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::Notify;

// This ceiling paces a writer that runs ahead; it is not startup prebuffering or target latency.
pub(super) const AUDIO_PACING_CEILING: Duration = Duration::from_secs(1);
pub(super) const MAX_VIDEO_FRAMES: usize = 30;

const VIDEO_ONLY_CEILING: Duration = Duration::from_millis(16);
const VIDEO_EARLY_TOLERANCE: Duration = Duration::from_millis(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Clock {
    media: Duration,
    wall: Instant,
}

impl Clock {
    pub(super) fn new(media: Duration, wall: Instant) -> Self {
        Self { media, wall }
    }

    pub(super) fn now_at(self, wall: Instant) -> Duration {
        self.media
            .saturating_add(wall.saturating_duration_since(self.wall))
    }
}

#[derive(Clone, Copy)]
struct AudioState {
    generation: u64,
    anchor: Option<Clock>,
}

#[derive(Default)]
pub(super) struct MediaClock {
    audio: Mutex<Option<AudioState>>,
    changed: Notify,
}

impl MediaClock {
    pub(super) fn audio(self: &Arc<Self>, generation: u64) -> AudioLease {
        let notify = {
            let mut state = self.audio.lock().expect("media clock mutex poisoned");
            let notify = state.is_some_and(|current| current.anchor.is_some());
            *state = Some(AudioState {
                generation,
                anchor: None,
            });
            notify
        };
        if notify {
            self.changed.notify_one();
        }
        AudioLease {
            generation,
            clock: self.clone(),
        }
    }

    pub(super) fn audio_anchor(&self) -> Option<Clock> {
        (*self.audio.lock().expect("media clock mutex poisoned")).and_then(|state| state.anchor)
    }

    pub(super) async fn changed(&self) {
        self.changed.notified().await;
    }

    fn anchor_audio(&self, generation: u64, anchor: Clock) -> bool {
        let notify = {
            let mut state = self.audio.lock().expect("media clock mutex poisoned");
            let Some(current) = state
                .as_mut()
                .filter(|state| state.generation == generation)
            else {
                return false;
            };
            let notify = current.anchor.is_none();
            current.anchor = Some(anchor);
            notify
        };
        if notify {
            self.changed.notify_one();
        }
        true
    }

    fn clear_audio(&self, generation: u64) -> bool {
        let notify = {
            let mut state = self.audio.lock().expect("media clock mutex poisoned");
            let Some(current) = (*state).filter(|state| state.generation == generation) else {
                return false;
            };
            *state = None;
            current.anchor.is_some()
        };
        if notify {
            self.changed.notify_one();
        }
        true
    }

    fn invalidate_audio(&self, generation: u64) -> bool {
        let notify = {
            let mut state = self.audio.lock().expect("media clock mutex poisoned");
            let Some(current) = state
                .as_mut()
                .filter(|state| state.generation == generation)
            else {
                return false;
            };
            current.anchor.take().is_some()
        };
        if notify {
            self.changed.notify_one();
        }
        true
    }
}

pub(super) struct AudioLease {
    generation: u64,
    clock: Arc<MediaClock>,
}

impl AudioLease {
    pub(super) fn anchor(&self, end: Duration, buffered: Duration, wall: Instant) -> bool {
        self.clock.anchor_audio(
            self.generation,
            Clock::new(audio_media_position(end, buffered), wall),
        )
    }

    pub(super) fn invalidate(&self) -> bool {
        self.clock.invalidate_audio(self.generation)
    }
}

impl Drop for AudioLease {
    fn drop(&mut self) {
        self.clock.clear_audio(self.generation);
    }
}

fn audio_media_position(end: Duration, buffered: Duration) -> Duration {
    end.saturating_sub(buffered)
}

struct Scheduled<T> {
    timestamp: Duration,
    value: T,
}

pub(super) struct VideoScheduler<T> {
    pub(super) lower: Timeline,
    queue: VecDeque<Scheduled<T>>,
    fallback: Option<Clock>,
    using_audio: bool,
}

pub(super) struct VideoAdvance<T> {
    pub(super) due: Option<T>,
    pub(super) deadline: Option<Instant>,
    pub(super) skipped_due: usize,
}

impl<T> Default for VideoScheduler<T> {
    fn default() -> Self {
        Self {
            lower: Timeline::default(),
            queue: VecDeque::with_capacity(MAX_VIDEO_FRAMES),
            fallback: None,
            using_audio: false,
        }
    }
}

impl<T> VideoScheduler<T> {
    pub(super) fn has_capacity(&self) -> bool {
        self.queue.len() < MAX_VIDEO_FRAMES
    }

    pub(super) fn push(
        &mut self,
        timestamp: Duration,
        value: T,
        wall: Instant,
        has_playable_audio: bool,
    ) -> Result<(), T> {
        if !self.has_capacity() {
            return Err(value);
        }
        // Preserve audio startup and recovery even when the audio clock is not ready yet.
        if !has_playable_audio
            && let Some(clock) = self.fallback
            && timestamp > clock.now_at(wall).saturating_add(VIDEO_ONLY_CEILING)
        {
            self.fallback = Some(Clock::new(
                timestamp.saturating_sub(VIDEO_ONLY_CEILING),
                wall,
            ));
        }
        self.queue.push_back(Scheduled { timestamp, value });
        Ok(())
    }

    pub(super) fn discard_original(&mut self) {
        self.queue.clear();
    }

    pub(super) fn reset(&mut self) {
        self.lower = Timeline::default();
        self.queue.clear();
        self.fallback = None;
    }

    pub(super) fn reset_fallback(&mut self) {
        self.fallback = None;
    }

    pub(super) fn advance(&mut self, audio: Option<Clock>, wall: Instant) -> VideoAdvance<T> {
        let has_audio = audio.is_some();
        if has_audio != self.using_audio {
            self.fallback = None;
            self.using_audio = has_audio;
        }
        if audio.is_none() && self.fallback.is_none() {
            self.fallback = self
                .queue
                .front()
                .map(|frame| Clock::new(frame.timestamp, wall));
        }
        let clock = audio.or(self.fallback);
        let now = clock.map(|clock| clock.now_at(wall));
        let mut due = None;
        let mut skipped_due = 0_usize;
        while self.queue.front().is_some_and(|frame| {
            now.is_none_or(|now| frame.timestamp <= now.saturating_add(VIDEO_EARLY_TOLERANCE))
        }) {
            if due.is_some() {
                skipped_due += 1;
            }
            due = self.queue.pop_front().map(|frame| frame.value);
        }
        let deadline = match (clock, self.queue.front()) {
            (Some(clock), Some(next)) => {
                wall.checked_add(next.timestamp.saturating_sub(clock.now_at(wall)))
            }
            _ => None,
        };
        let lower_visible = self.lower.lower_visible();
        let deadline = self.lower.advance(deadline, |pts, _| {
            let Some(now) = now else {
                // If audio disappears while the original reader is parked,
                // only a lower picture can restart the video-only clock.
                if lower_visible {
                    self.fallback = Some(Clock::new(pts, wall));
                    return Decision::Present;
                }
                return Decision::Skip;
            };
            if pts <= now.saturating_add(VIDEO_EARLY_TOLERANCE) {
                Decision::Present
            } else {
                wall.checked_add(pts - now)
                    .map_or(Decision::Skip, Decision::Wait)
            }
        });
        VideoAdvance {
            due,
            deadline,
            skipped_due,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(micros: u64) -> Duration {
        Duration::from_micros(micros)
    }

    #[tokio::test]
    async fn nearby_waits_on_the_original_clock_without_delaying_primary_video() {
        let ms = Duration::from_millis;
        let wall = Instant::now();
        let mut video = VideoScheduler::default();
        let lower = video.lower.clock();
        video.push(ms(1_010), 1, wall, true).unwrap();
        let audio = Some(Clock::new(ms(1_000), wall));
        let (sent, mut shown) = tokio::sync::oneshot::channel();
        let read = lower.schedule(ms(1_040), move || sent.send(()).unwrap());
        let play = async {
            video.lower.changed().await;
            assert_eq!(video.advance(audio, wall).deadline, Some(wall + ms(10)));
            let first = video.advance(audio, wall + ms(10));
            assert_eq!(first.due, Some(1));
            assert_eq!(first.deadline, Some(wall + ms(40)));
            assert!(shown.try_recv().is_err());
            let next = video.advance(audio, wall + ms(40));
            assert!(next.due.is_none());
            assert!(next.deadline.is_none());
            assert_eq!(shown.try_recv(), Ok(()));
        };
        tokio::join!(read, play);
        video.reset();
        lower.closed().await;
    }

    #[test]
    fn clock_advances_monotonically_from_media_and_wall_anchor() {
        let wall = Instant::now();
        let clock = Clock::new(at(1_000_000), wall);

        assert_eq!(clock.now_at(wall), at(1_000_000));
        assert_eq!(clock.now_at(wall + at(250_000)), at(1_250_000));
    }

    #[test]
    fn audio_position_is_frame_end_less_buffered_audio() {
        assert_eq!(AUDIO_PACING_CEILING, Duration::from_secs(1));
        assert_eq!(
            audio_media_position(at(2_000_000), at(125_000)),
            at(1_875_000)
        );
        assert_eq!(audio_media_position(at(20_000), at(50_000)), Duration::ZERO);
    }

    #[test]
    fn old_audio_generation_cannot_update_or_clear_the_new_clock() {
        let media = Arc::new(MediaClock::default());
        let old = media.audio(4);
        assert!(old.anchor(at(1_000_000), Duration::ZERO, Instant::now()));
        let fresh = media.audio(5);
        assert!(fresh.anchor(at(2_000_000), Duration::ZERO, Instant::now()));

        assert!(!old.anchor(at(9_000_000), Duration::ZERO, Instant::now()));
        drop(old);
        assert_eq!(
            media.audio_anchor().map(|clock| clock.media),
            Some(at(2_000_000))
        );
        drop(fresh);
        assert!(media.audio_anchor().is_none());
    }

    #[test]
    fn dropped_pcm_invalidates_only_its_own_audio_anchor() {
        let media = Arc::new(MediaClock::default());
        let old = media.audio(1);
        assert!(old.anchor(at(1_000_000), Duration::ZERO, Instant::now()));
        let fresh = media.audio(2);
        assert!(fresh.anchor(at(2_000_000), Duration::ZERO, Instant::now()));

        assert!(!old.invalidate());
        assert_eq!(
            media.audio_anchor().map(|clock| clock.media),
            Some(at(2_000_000))
        );
        assert!(fresh.invalidate());
        assert!(media.audio_anchor().is_none());
        assert!(fresh.anchor(at(3_000_000), Duration::ZERO, Instant::now()));
        assert_eq!(
            media.audio_anchor().map(|clock| clock.media),
            Some(at(3_000_000))
        );
    }

    #[tokio::test]
    async fn first_audio_anchor_notifies_the_scheduler() {
        let media = Arc::new(MediaClock::default());
        let lease = media.audio(1);

        assert!(lease.anchor(at(1_000_000), Duration::ZERO, Instant::now()));
        media.changed().await;
    }

    #[test]
    fn pcm_frame_end_uses_wire_pts_and_interleaved_sample_count() {
        let wire = moq_net::Timestamp::from_micros(1_000_000).expect("valid wire timestamp");
        let ten_ms_stereo_f32 = 480 * 2 * size_of::<f32>();

        let start = Duration::try_from(wire).unwrap();
        assert_eq!(start, at(1_000_000));
        assert_eq!(
            crate::runtime::playback_audio_continuity::FrameTiming::new(
                start,
                ten_ms_stereo_f32,
                48_000,
                2
            )
            .end(),
            at(1_010_000)
        );
    }

    #[test]
    fn video_only_limits_lead_without_delaying_on_time_frames() {
        let wall = Instant::now();
        let mut video = VideoScheduler::default();
        video.push(at(0), 0, wall, false).unwrap();
        assert_eq!(video.advance(None, wall).due, Some(0));

        let received = wall + at(5_000);
        video.push(at(100_000), 1, received, false).unwrap();
        let waiting = video.advance(None, received);
        assert_eq!(waiting.deadline, Some(received + at(16_000)));
        assert_eq!(video.advance(None, received + at(16_000)).due, Some(1));

        let later = wall + at(60_000);
        video.push(at(133_333), 2, later, false).unwrap();
        assert_eq!(video.advance(None, later).due, Some(2));
    }

    #[test]
    fn playable_audio_preserves_pacing_while_waiting_for_its_clock() {
        let wall = Instant::now();
        let mut video = VideoScheduler::default();
        video.push(at(0), 0, wall, true).unwrap();
        assert_eq!(video.advance(None, wall).due, Some(0));
        video.push(at(100_000), 1, wall, true).unwrap();
        assert_eq!(video.advance(None, wall).deadline, Some(wall + at(100_000)));

        let audio = Clock::new(at(100_000), wall);
        assert_eq!(video.advance(Some(audio), wall).due, Some(1));
        video.push(at(200_000), 2, wall, true).unwrap();
        assert_eq!(video.advance(None, wall).due, Some(2));
        video.push(at(300_000), 3, wall, true).unwrap();
        assert_eq!(video.advance(None, wall).deadline, Some(wall + at(100_000)));
    }

    #[test]
    fn first_video_frame_builds_fallback_without_audio() {
        let wall = Instant::now();
        let mut video = VideoScheduler::default();
        assert!(video.push(at(900_000), 1, wall, false).is_ok());

        let advance = video.advance(None, wall);

        assert_eq!(advance.due, Some(1));
        assert!(video.fallback.is_some());
    }

    #[test]
    fn audio_source_switch_resets_and_rebuilds_fallback() {
        let wall = Instant::now();
        let mut video = VideoScheduler::default();
        assert!(video.push(at(2_000_000), 1, wall, true).is_ok());
        assert!(video.push(at(3_000_000), 2, wall, true).is_ok());
        video.advance(None, wall);
        assert!(video.fallback.is_some());

        video.advance(Some(Clock::new(at(2_000_000), wall)), wall);
        assert!(video.fallback.is_none());

        video.advance(None, wall + at(10_000));
        assert_eq!(video.fallback.map(|clock| clock.media), Some(at(3_000_000)));
    }

    #[test]
    fn audio_generation_change_rebuilds_video_fallback() {
        let wall = Instant::now();
        let mut video = VideoScheduler::default();
        assert!(video.push(at(10_000), 1, wall, true).is_ok());
        assert!(video.push(at(20_000), 2, wall, true).is_ok());
        video.advance(None, wall);
        let previous = video.fallback;

        video.reset_fallback();
        video.advance(None, wall + at(5_000));

        assert_ne!(video.fallback, previous);
        assert_eq!(video.fallback.map(|clock| clock.media), Some(at(20_000)));
    }

    #[test]
    fn only_latest_due_video_frame_is_returned_and_future_frame_remains() {
        let wall = Instant::now();
        let mut video = VideoScheduler::default();
        assert!(video.push(at(10_000), 1, wall, true).is_ok());
        assert!(video.push(at(20_000), 2, wall, true).is_ok());
        assert!(video.push(at(30_000), 3, wall, true).is_ok());
        assert!(video.push(at(100_000), 4, wall, true).is_ok());

        let advance = video.advance(Some(Clock::new(at(50_000), wall)), wall);

        assert_eq!(advance.due, Some(3));
        assert_eq!(video.queue.len(), 1);
        assert_eq!(advance.deadline, wall.checked_add(at(50_000)));
    }

    #[test]
    fn decoder_replacement_clears_queue_and_fallback_clock() {
        let wall = Instant::now();
        let mut video = VideoScheduler::default();
        assert!(video.push(at(10_000), 1, wall, false).is_ok());
        assert!(video.push(at(20_000), 2, wall, false).is_ok());
        video.advance(None, wall);

        video.reset();

        assert!(video.queue.is_empty());
        assert!(video.fallback.is_none());
        assert!(video.has_capacity());
    }

    #[test]
    fn video_queue_rejects_frames_beyond_its_capacity() {
        let wall = Instant::now();
        let mut video = VideoScheduler::default();
        for value in 0..MAX_VIDEO_FRAMES {
            assert!(video.push(at(value as u64), value, wall, false).is_ok());
        }

        assert_eq!(
            video.push(at(99_000), MAX_VIDEO_FRAMES, wall, false),
            Err(MAX_VIDEO_FRAMES)
        );
        assert_eq!(video.queue.len(), MAX_VIDEO_FRAMES);
        assert!(!video.has_capacity());
    }

    #[test]
    fn scaled_media_time_preserves_precision_and_rejects_unscaled_keys() {
        let pts = moq_net::Timestamp::from_scale(3_003, 90_000).unwrap();
        assert_eq!(
            Duration::try_from(pts).unwrap(),
            Duration::from_nanos(33_366_666)
        );
        assert!(Duration::try_from(moq_net::Timestamp::unscaled(3_003)).is_err());
        assert_eq!(
            crate::runtime::playback_audio_continuity::FrameTiming::new(
                Duration::ZERO,
                usize::MAX,
                1,
                1
            )
            .end(),
            Duration::from_micros(u64::MAX)
        );
    }
}
