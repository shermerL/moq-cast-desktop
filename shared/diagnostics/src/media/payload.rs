//! Only the open developer panel samples these counters. A producer owns its reader
//! and releases it before the catalog is finished, even if the UI retains a record.
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

type Read = Box<dyn Fn() -> Option<(String, u64)> + Send>;

#[derive(Default)]
struct Rate {
    read: Option<Read>,
    checked: Option<Instant>,
    baseline: Option<(String, u64)>,
    mbps: Option<f64>,
}

impl Rate {
    fn sample(&mut self, now: Instant) -> Option<f64> {
        let elapsed = self.checked.map(|then| now.saturating_duration_since(then));
        if elapsed.is_some_and(|dt| dt < Duration::from_secs(1)) {
            return self.mbps;
        }
        let read = self.read.as_ref()?;
        self.checked = Some(now);
        let Some((key, bytes)) = read() else {
            self.baseline = None;
            self.mbps = None;
            return None;
        };
        self.mbps = self.baseline.take().and_then(|(old_key, old_bytes)| {
            let elapsed = elapsed?;
            if key != old_key || elapsed >= Duration::from_secs(2) {
                return None;
            }
            Some(bytes.checked_sub(old_bytes)? as f64 * 8.0 / elapsed.as_secs_f64() / 1_000_000.0)
        });
        self.baseline = Some((key, bytes));
        self.mbps
    }
}

#[derive(Clone, Default)]
pub(super) struct Payload {
    video: Arc<Mutex<Rate>>,
    audio: Arc<Mutex<Rate>>,
}

impl std::fmt::Debug for Payload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Payload")
    }
}

impl Payload {
    pub(super) fn sample(&self) -> (Option<f64>, Option<f64>) {
        let now = Instant::now();
        let video = self.video.lock().unwrap().sample(now);
        let audio = self.audio.lock().unwrap().sample(now);
        (video, audio)
    }

    pub(super) fn tracks(&self) -> (PayloadTrack, PayloadTrack) {
        (
            PayloadTrack(self.video.clone()),
            PayloadTrack(self.audio.clone()),
        )
    }
}

/// Owned by one publishing task, never by a subscriber.
pub struct PayloadTrack(Arc<Mutex<Rate>>);

impl PayloadTrack {
    /// Start a fresh measurement on every transition to live, even for the same key.
    pub fn live(&mut self, read: impl Fn() -> Option<(String, u64)> + Send + 'static) {
        *self.0.lock().unwrap() = Rate {
            read: Some(Box::new(read)),
            ..Rate::default()
        };
    }

    /// Stop reading before an on-demand encoder waits for viewers.
    pub fn idle(&mut self) {
        *self.0.lock().unwrap() = Rate::default();
    }
}
impl Drop for PayloadTrack {
    fn drop(&mut self) {
        self.idle();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn payload_uses_real_time_and_requires_one_continuous_track() {
        let current = Arc::new(Mutex::new(Some(("0.avc3".to_owned(), 120_u64))));
        let read = current.clone();
        let mut rate = Rate {
            read: Some(Box::new(move || read.lock().unwrap().clone())),
            ..Rate::default()
        };
        let start = Instant::now();
        let mut at = |ms| rate.sample(start + Duration::from_millis(ms));
        assert_eq!(at(0), None);
        current.lock().unwrap().as_mut().unwrap().1 += 125000;
        assert_eq!(at(100), None);
        assert_eq!(at(1250), Some(0.8));
        assert_eq!(at(1300), Some(0.8));
        assert_eq!(at(2250), Some(0.0));
        *current.lock().unwrap() = Some(("0.avc3/1".to_owned(), 200_000));
        assert_eq!(at(3250), None);
        current.lock().unwrap().as_mut().unwrap().1 = 30;
        assert_eq!(at(4250), None);
        assert_eq!(at(6250), None);
        *current.lock().unwrap() = None;
        assert_eq!(at(7250), None);
    }

    #[test]
    fn on_demand_restart_audio_failure_and_termination_are_independent() {
        let p = Payload::default();
        let (mut v, mut a) = p.tracks();
        let resource = Arc::new(());
        let hold = resource.clone();
        v.live(move || {
            let _ = &hold;
            Some(("video".into(), 100))
        });
        a.live(|| Some(("audio".into(), 200)));
        let start = Instant::now();
        let sample = |s| {
            p.video
                .lock()
                .unwrap()
                .sample(start + Duration::from_secs(s))
        };
        assert_eq!(sample(0), None);
        assert_eq!(sample(1), Some(0.0));
        drop(a);
        assert!(p.audio.lock().unwrap().read.is_none());
        assert_eq!(sample(2), Some(0.0));
        v.idle();
        assert_eq!(Arc::strong_count(&resource), 1);
        assert_eq!(sample(3), None);
        v.live(|| Some(("video".into(), 1000)));
        assert_eq!(sample(4), None);
        drop(v);
        assert_eq!(p.sample(), (None, None));
    }
}
