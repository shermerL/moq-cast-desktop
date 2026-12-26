//! Sampling the local catalog neither subscribes to media nor counts each viewer.
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use moq_mux::catalog::Producer;
use moqcast_diagnostics::health::{
    EncodeLoadSample, PublisherWindowInput, Reset, TransportAttribution, TransportSnapshot,
};
use moqcast_diagnostics::media::{PayloadTrack, PublicationHealth};

fn only(mut keys: impl Iterator<Item = String>) -> Option<String> {
    let key = keys.next()?;
    keys.next().is_none().then_some(key)
}

pub(super) fn bind_video(track: &mut PayloadTrack, catalog: &Producer) {
    let catalog = catalog.clone();
    track.live(move || {
        let key = only(
            catalog
                .snapshot()
                .video
                .renditions
                .into_iter()
                .filter_map(|(key, config)| config.enabled.then_some(key)),
        )?;
        Some((key.clone(), catalog.sent(&key)?.bytes))
    });
}

pub(super) fn bind_audio(track: &mut PayloadTrack, catalog: &Producer) {
    let catalog = catalog.clone();
    track.live(move || {
        let key = only(
            catalog
                .snapshot()
                .audio
                .renditions
                .into_iter()
                .filter_map(|(key, config)| config.enabled.then_some(key)),
        )?;
        Some((key.clone(), catalog.sent(&key)?.bytes))
    });
}

type HealthRead = Box<dyn Fn() -> Option<PublisherSample> + Send>;

struct PublisherSample {
    track_key: Option<String>,
    frames: u64,
    bytes: u64,
    keyframes: u64,
    skipped: u64,
    target_bitrate_bps: Option<u64>,
    grant_bps: Option<u64>,
    encode_stats: Option<EncodeLoadSample>,
    transport: TransportSnapshot,
}

fn read_transport(monitor: Option<&moq_tokio::connection::Monitor>) -> TransportSnapshot {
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
    TransportSnapshot {
        attribution: TransportAttribution::Attributable {
            session_id: after.connects,
        },
        rtt: stats.rtt,
        send_rate_bps: stats.estimated_send_rate.map(|rate| rate.as_bps()),
        sent_bytes: stats.bytes_sent,
        lost_bytes: stats.bytes_lost,
        lost_packets: stats.packets_lost,
        streams_evicted: stats.streams_evicted,
        credit_stalls: stats.credit_stalls,
        credit_stalled: stats.credit_stalled,
        sample_age: Some(stats.at.elapsed()),
    }
}

const PUBLISHER_TICK_PERIOD: Duration = Duration::from_secs(1);
const PUBLISHER_MIN_INTERVAL: Duration = Duration::from_millis(250);

trait PublisherHealthSink: Send {
    fn limits(&self) -> moqcast_diagnostics::media::PublicationLimits;
    fn observe(&mut self, input: &PublisherWindowInput);
    fn reset(&mut self, reason: Reset);
}

impl PublisherHealthSink for PublicationHealth {
    fn limits(&self) -> moqcast_diagnostics::media::PublicationLimits {
        PublicationHealth::limits(self)
    }

    fn observe(&mut self, input: &PublisherWindowInput) {
        PublicationHealth::observe(self, input);
    }

    fn reset(&mut self, reason: Reset) {
        PublicationHealth::reset(self, reason);
    }
}

struct SamplerState<H: PublisherHealthSink = PublicationHealth> {
    origin: Instant,
    reader: Option<HealthRead>,
    last_sample_at: Option<Instant>,
    next_deadline: Option<Instant>,
    health: H,
}

impl<H: PublisherHealthSink> SamplerState<H> {
    fn new(health: H, origin: Instant) -> Self {
        Self {
            origin,
            reader: None,
            last_sample_at: None,
            next_deadline: None,
            health,
        }
    }

    fn set_live(&mut self, read: HealthRead) {
        let was_live = self.reader.is_some();
        self.reader = Some(read);
        self.last_sample_at = None;
        self.next_deadline = None;
        if was_live {
            self.health.reset(Reset::Replaced);
        }
    }

    fn set_idle(&mut self) {
        self.reader = None;
        self.last_sample_at = None;
        self.next_deadline = None;
        self.health.reset(Reset::NoDemand);
    }

    fn next_sleep_target(&self, now: Instant) -> Instant {
        self.next_deadline
            .unwrap_or(now + PUBLISHER_TICK_PERIOD)
            .max(now + Duration::from_millis(10))
    }

    fn sample_at(&mut self, now: Instant) {
        let Some(read) = self.reader.as_ref() else {
            return;
        };
        let Some(sample) = read() else {
            self.last_sample_at = None;
            self.next_deadline = None;
            self.health.reset(Reset::Stale);
            return;
        };
        let end = PUBLISHER_TICK_PERIOD + now.saturating_duration_since(self.origin);
        let start = match self.last_sample_at {
            None => {
                // First sample after live start or discontinuity establishes a clean baseline.
                self.next_deadline = Some(now + PUBLISHER_TICK_PERIOD);
                end.saturating_sub(PUBLISHER_TICK_PERIOD)
            }
            Some(prev) => {
                let span = now.saturating_duration_since(prev);
                let deadline = self.next_deadline.unwrap_or(prev + PUBLISHER_TICK_PERIOD);
                let skipped = now
                    .checked_duration_since(deadline)
                    .map_or(0, |late| late.as_secs());
                if skipped != 0 || span >= PUBLISHER_TICK_PERIOD * 2 {
                    // Any missed scheduled tick invalidates the active streak and rebaselines
                    // cleanly before grading the next complete 1-second interval.
                    self.health.reset(Reset::Stale);
                    self.next_deadline = Some(now + PUBLISHER_TICK_PERIOD);
                    end.saturating_sub(PUBLISHER_TICK_PERIOD)
                } else {
                    if span < PUBLISHER_MIN_INTERVAL {
                        return;
                    }
                    let mut next = deadline + PUBLISHER_TICK_PERIOD;
                    if next.saturating_duration_since(now) < PUBLISHER_MIN_INTERVAL {
                        next = now + PUBLISHER_TICK_PERIOD;
                    }
                    self.next_deadline = Some(next);
                    PUBLISHER_TICK_PERIOD + prev.saturating_duration_since(self.origin)
                }
            }
        };
        self.last_sample_at = Some(now);
        let limits = self.health.limits();
        self.health.observe(&PublisherWindowInput {
            start,
            end,
            age: Duration::ZERO,
            demand_active: true,
            track_key: sample.track_key,
            frames: sample.frames,
            bytes: sample.bytes,
            keyframes: sample.keyframes,
            skipped: sample.skipped,
            target_bitrate_bps: sample.target_bitrate_bps,
            grant_bps: sample.grant_bps,
            encode_stats: sample.encode_stats,
            encode_time_overloaded: false,
            send_limit: limits.send_limit,
            published_size: limits.published_size,
            transport: sample.transport,
        });
    }
}

struct HealthSamplerGuard {
    state: Arc<Mutex<SamplerState>>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl HealthSamplerGuard {
    fn new(health: PublicationHealth) -> Self {
        Self {
            state: Arc::new(Mutex::new(SamplerState::new(health, Instant::now()))),
            task: None,
        }
    }

    fn set_live(
        &mut self,
        catalog: &Producer,
        publication: &moq_video::encode::Publication,
        monitor: Option<&moq_tokio::connection::Monitor>,
    ) {
        let catalog = catalog.clone();
        let publication = publication.clone();
        let monitor = monitor.cloned();
        let read: HealthRead = Box::new(move || {
            let key = only(
                catalog
                    .snapshot()
                    .video
                    .renditions
                    .into_iter()
                    .filter_map(|(key, config)| config.enabled.then_some(key)),
            )?;
            let sent = catalog.sent(&key)?;
            let encode_stats = publication.encode_stats().map(|stats| EncodeLoadSample {
                encoded_frames: stats.encoded_frames,
                encoder_missed_frames: stats.encoder_missed_frames,
                encode_busy_us: stats.encode_busy_us,
            });
            Some(PublisherSample {
                track_key: Some(key),
                frames: sent.frames,
                bytes: sent.bytes,
                keyframes: sent.keyframes,
                skipped: sent.skipped,
                target_bitrate_bps: sent.bitrate,
                grant_bps: publication.grant().map(|rate| rate.as_bps()),
                encode_stats,
                transport: read_transport(monitor.as_ref()),
            })
        });
        self.state.lock().unwrap().set_live(read);
        if self.task.is_none() {
            let state = Arc::downgrade(&self.state);
            self.task = Some(tokio::spawn(async move {
                loop {
                    let target = {
                        let Some(state) = state.upgrade() else {
                            return;
                        };
                        state.lock().unwrap().next_sleep_target(Instant::now())
                    };
                    tokio::time::sleep_until(tokio::time::Instant::from_std(target)).await;
                    let Some(state) = state.upgrade() else {
                        return;
                    };
                    state.lock().unwrap().sample_at(Instant::now());
                }
            }));
        }
    }

    fn set_idle(&mut self) {
        // Release the catalog clone synchronously before returning to catalog.finish().
        self.state.lock().unwrap().set_idle();
    }
}

impl Drop for HealthSamplerGuard {
    fn drop(&mut self) {
        self.state.lock().unwrap().set_idle();
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

// Keep the capture future pinned across state changes. Even a coalesced transition
// back to Live starts a new interval because sent(key) can survive encoder restarts.
pub(super) async fn video<F: Future>(
    mut track: PayloadTrack,
    health: PublicationHealth,
    catalog: &Producer,
    mut publication: moq_video::encode::Publication,
    monitor: Option<moq_tokio::connection::Monitor>,
    driver: F,
) -> F::Output {
    let mut driver = std::pin::pin!(driver);
    let mut sampler = HealthSamplerGuard::new(health);
    loop {
        if matches!(
            publication.state().status(),
            moq_video::encode::Status::Live
        ) {
            bind_video(&mut track, catalog);
            sampler.set_live(catalog, &publication, monitor.as_ref());
        } else {
            track.idle();
            sampler.set_idle();
        }
        tokio::select! {
            biased;
            result = &mut driver => return result,
            change = publication.changed() => if change.is_none() {
                track.idle();
                sampler.set_idle();
                return driver.await;
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub(super) async fn audio<F: Future>(
    mut track: PayloadTrack,
    catalog: &Producer,
    mut publication: moq_audio::encode::Publication,
    driver: F,
) -> F::Output {
    let mut driver = std::pin::pin!(driver);
    loop {
        if matches!(
            publication.state().status(),
            moq_audio::encode::Status::Live
        ) {
            bind_audio(&mut track, catalog);
        } else {
            track.idle();
        }
        tokio::select! {
            biased;
            result = &mut driver => return result,
            change = publication.changed() => if change.is_none() {
                track.idle();
                return driver.await;
            }
        }
    }
}

#[cfg(test)]
mod health_sampler_tests {
    use super::*;
    use moqcast_diagnostics::health::{Role, SessionTracker, Verdict};
    use moqcast_diagnostics::media::PublicationLimits;

    struct LocalSink {
        tracker: SessionTracker,
        limits: PublicationLimits,
    }

    impl LocalSink {
        fn new(limit: (u32, u32)) -> Self {
            Self {
                tracker: SessionTracker::new(Role::Publisher, 1),
                limits: PublicationLimits {
                    send_limit: Some(limit),
                    published_size: Some(limit),
                },
            }
        }
    }

    impl PublisherHealthSink for LocalSink {
        fn limits(&self) -> PublicationLimits {
            self.limits
        }

        fn observe(&mut self, input: &PublisherWindowInput) {
            let _ = self.tracker.observe_publisher(input);
        }

        fn reset(&mut self, reason: Reset) {
            self.tracker.reset(reason);
        }
    }

    fn sample_with(frames: u64, skipped: u64) -> PublisherSample {
        sample_with_load(
            frames,
            skipped,
            Some(EncodeLoadSample {
                encoded_frames: frames,
                encoder_missed_frames: 0,
                encode_busy_us: frames * 3_000,
            }),
            TransportSnapshot {
                attribution: TransportAttribution::Unattributed,
                ..Default::default()
            },
        )
    }

    fn sample_with_load(
        frames: u64,
        skipped: u64,
        encode_stats: Option<EncodeLoadSample>,
        transport: TransportSnapshot,
    ) -> PublisherSample {
        PublisherSample {
            track_key: Some("video/0.avc3".into()),
            frames,
            bytes: frames * 12_000,
            keyframes: 1,
            skipped,
            target_bitrate_bps: Some(4_000_000),
            grant_bps: None,
            encode_stats,
            transport,
        }
    }

    #[test]
    fn single_missed_tick_and_long_pause_reset_streaks_without_combining_severe_windows() {
        let origin = Instant::now();
        let mut sampler = SamplerState::new(LocalSink::new((1920, 1080)), origin);
        let next = Arc::new(Mutex::new(Some(sample_with(30, 0))));
        let reader_slot = next.clone();
        sampler.set_live(Box::new(move || reader_slot.lock().unwrap().take()));

        // Baseline at t=0s, then 1 severe skip window at t=1.0s (streak=1, not yet confirmed).
        sampler.sample_at(origin);
        *next.lock().unwrap() = Some(sample_with(58, 2));
        sampler.sample_at(origin + Duration::from_secs(1));
        assert_eq!(sampler.health.tracker.view().debounced, Verdict::Unknown);

        // Single missed tick: 2.0s deadline skipped, next sample arrives at 3.1s (span = 2.1s).
        // Must invalidate the pre-gap streak and rebaseline instead of confirming Unhealthy.
        *next.lock().unwrap() = Some(sample_with(86, 4));
        sampler.sample_at(origin + Duration::from_millis(3_100));
        assert_eq!(sampler.health.tracker.view().debounced, Verdict::Unknown);

        // First post-gap window at 4.1s is only streak 1 (not combined with t=1.0s).
        *next.lock().unwrap() = Some(sample_with(114, 6));
        sampler.sample_at(origin + Duration::from_millis(4_100));
        assert_eq!(sampler.health.tracker.view().debounced, Verdict::Unknown);

        // Long 5s pause (next sample at 9.1s) also resets streak and rebaselines cleanly.
        *next.lock().unwrap() = Some(sample_with(142, 8));
        sampler.sample_at(origin + Duration::from_millis(9_100));
        assert_eq!(sampler.health.tracker.view().debounced, Verdict::Unknown);

        // First post-pause delta window at 10.1s is streak 1.
        *next.lock().unwrap() = Some(sample_with(170, 10));
        sampler.sample_at(origin + Duration::from_millis(10_100));
        assert_eq!(sampler.health.tracker.view().debounced, Verdict::Unknown);

        // Second consecutive post-pause severe skip window confirms diagnostic Unhealthy,
        // while ordinary-mode 720p advice remains false on capture-only skips (low busy ratio).
        *next.lock().unwrap() = Some(sample_with(198, 12));
        sampler.sample_at(origin + Duration::from_millis(11_100));
        let view = sampler.health.tracker.view();
        assert_eq!(view.debounced, Verdict::Unhealthy);
        assert!(!view.suggest_720p_next_share);
    }

    #[test]
    fn production_sampler_triggers_720p_hint_only_on_measured_local_overload_above_720p() {
        let origin = Instant::now();
        let unattributed = TransportSnapshot {
            attribution: TransportAttribution::Unattributed,
            ..Default::default()
        };

        // 1. Positive case at 1080p: sustained high local encode busy time triggers 720p hint.
        let mut overloaded = SamplerState::new(LocalSink::new((1920, 1080)), origin);
        let slot = Arc::new(Mutex::new(Some(sample_with_load(
            30,
            0,
            Some(EncodeLoadSample {
                encoded_frames: 30,
                encoder_missed_frames: 0,
                encode_busy_us: 100_000,
            }),
            unattributed,
        ))));
        let reader = slot.clone();
        overloaded.set_live(Box::new(move || reader.lock().unwrap().take()));
        overloaded.sample_at(origin);

        *slot.lock().unwrap() = Some(sample_with_load(
            52,
            8,
            Some(EncodeLoadSample {
                encoded_frames: 52,
                encoder_missed_frames: 8,
                encode_busy_us: 1_020_000,
            }),
            unattributed,
        ));
        overloaded.sample_at(origin + Duration::from_secs(1));
        assert!(!overloaded.health.tracker.view().suggest_720p_next_share);

        *slot.lock().unwrap() = Some(sample_with_load(
            74,
            16,
            Some(EncodeLoadSample {
                encoded_frames: 74,
                encoder_missed_frames: 16,
                encode_busy_us: 1_940_000,
            }),
            unattributed,
        ));
        overloaded.sample_at(origin + Duration::from_secs(2));
        let view = overloaded.health.tracker.view();
        assert_eq!(view.debounced, Verdict::Unhealthy);
        assert!(view.suggest_720p_next_share);

        // 2. Credit-stall suppression on Relay: identical local load with credit stalls must suppress hint.
        let mut stalled = SamplerState::new(LocalSink::new((1920, 1080)), origin);
        let relay = |stalls, sent| TransportSnapshot {
            attribution: TransportAttribution::Attributable { session_id: 1 },
            rtt: Some(Duration::from_millis(25)),
            send_rate_bps: Some(10_000_000),
            sent_bytes: Some(sent),
            lost_bytes: Some(0),
            lost_packets: Some(0),
            credit_stalls: Some(stalls),
            credit_stalled: Some(Duration::from_millis(stalls * 50)),
            sample_age: Some(Duration::from_millis(20)),
            ..Default::default()
        };
        let slot = Arc::new(Mutex::new(Some(sample_with_load(
            30,
            0,
            Some(EncodeLoadSample {
                encoded_frames: 30,
                encoder_missed_frames: 0,
                encode_busy_us: 100_000,
            }),
            relay(0, 300_000),
        ))));
        let reader = slot.clone();
        stalled.set_live(Box::new(move || reader.lock().unwrap().take()));
        stalled.sample_at(origin);
        *slot.lock().unwrap() = Some(sample_with_load(
            52,
            8,
            Some(EncodeLoadSample {
                encoded_frames: 52,
                encoder_missed_frames: 8,
                encode_busy_us: 1_020_000,
            }),
            relay(1, 600_000),
        ));
        stalled.sample_at(origin + Duration::from_secs(1));
        *slot.lock().unwrap() = Some(sample_with_load(
            74,
            16,
            Some(EncodeLoadSample {
                encoded_frames: 74,
                encoder_missed_frames: 16,
                encode_busy_us: 1_940_000,
            }),
            relay(2, 900_000),
        ));
        stalled.sample_at(origin + Duration::from_secs(2));
        assert!(!stalled.health.tracker.view().suggest_720p_next_share);

        // 3. 720p cap: identical sustained overload at 720p never suggests 720p again.
        let mut at_720p = SamplerState::new(LocalSink::new((1280, 720)), origin);
        let slot = Arc::new(Mutex::new(Some(sample_with_load(
            30,
            0,
            Some(EncodeLoadSample {
                encoded_frames: 30,
                encoder_missed_frames: 0,
                encode_busy_us: 100_000,
            }),
            unattributed,
        ))));
        let reader = slot.clone();
        at_720p.set_live(Box::new(move || reader.lock().unwrap().take()));
        at_720p.sample_at(origin);
        *slot.lock().unwrap() = Some(sample_with_load(
            52,
            8,
            Some(EncodeLoadSample {
                encoded_frames: 52,
                encoder_missed_frames: 8,
                encode_busy_us: 1_020_000,
            }),
            unattributed,
        ));
        at_720p.sample_at(origin + Duration::from_secs(1));
        *slot.lock().unwrap() = Some(sample_with_load(
            74,
            16,
            Some(EncodeLoadSample {
                encoded_frames: 74,
                encoder_missed_frames: 16,
                encode_busy_us: 1_940_000,
            }),
            unattributed,
        ));
        at_720p.sample_at(origin + Duration::from_secs(2));
        assert!(!at_720p.health.tracker.view().suggest_720p_next_share);
    }

    #[test]
    fn absent_sample_and_coalesced_same_key_restart_clear_stale_evidence() {
        let origin = Instant::now();
        let mut sampler = SamplerState::new(LocalSink::new((1920, 1080)), origin);
        let next = Arc::new(Mutex::new(Some(sample_with(30, 0))));
        let reader_slot = next.clone();
        sampler.set_live(Box::new(move || reader_slot.lock().unwrap().take()));

        // Build confirmed Unhealthy skipped state over baseline + 2 severe windows.
        sampler.sample_at(origin);
        *next.lock().unwrap() = Some(sample_with(58, 2));
        sampler.sample_at(origin + Duration::from_secs(1));
        *next.lock().unwrap() = Some(sample_with(86, 4));
        sampler.sample_at(origin + Duration::from_secs(2));
        assert_eq!(sampler.health.tracker.view().debounced, Verdict::Unhealthy);

        // Absent sample clears tracker and live window immediately.
        *next.lock().unwrap() = None;
        sampler.sample_at(origin + Duration::from_secs(3));
        assert_eq!(sampler.health.tracker.view().debounced, Verdict::Unknown);
        assert!(sampler.health.tracker.view().latest.is_none());

        // Rebuild confirmed Unhealthy state, then simulate coalesced Live -> Live restart
        // where the same track key and cumulative counters survive.
        *next.lock().unwrap() = Some(sample_with(100, 4));
        sampler.sample_at(origin + Duration::from_secs(4));
        *next.lock().unwrap() = Some(sample_with(128, 6));
        sampler.sample_at(origin + Duration::from_secs(5));
        *next.lock().unwrap() = Some(sample_with(156, 8));
        sampler.sample_at(origin + Duration::from_secs(6));
        assert_eq!(sampler.health.tracker.view().debounced, Verdict::Unhealthy);

        let restart_slot = next.clone();
        sampler.set_live(Box::new(move || restart_slot.lock().unwrap().take()));
        assert_eq!(sampler.health.tracker.view().debounced, Verdict::Unknown);
        assert!(sampler.health.tracker.view().latest.is_none());

        // First post-restart sample establishes a new baseline only.
        *next.lock().unwrap() = Some(sample_with(184, 10));
        sampler.sample_at(origin + Duration::from_secs(7));
        assert_eq!(sampler.health.tracker.view().debounced, Verdict::Unknown);

        // set_idle prevents any subsequent tick from committing.
        sampler.set_idle();
        *next.lock().unwrap() = Some(sample_with(212, 12));
        sampler.sample_at(origin + Duration::from_secs(8));
        assert_eq!(sampler.health.tracker.view().debounced, Verdict::Unknown);
        assert!(sampler.health.tracker.view().latest.is_none());
    }
}
