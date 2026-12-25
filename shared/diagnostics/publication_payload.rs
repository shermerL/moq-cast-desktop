//! Sampling the local catalog neither subscribes to media nor counts each viewer.
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use moq_mux::catalog::Producer;
use moqcast_diagnostics::health::{
    PublisherWindowInput, Reset, TransportAttribution, TransportSnapshot,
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

struct HealthSamplerGuard {
    reader: Arc<Mutex<Option<HealthRead>>>,
    health: PublicationHealth,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl HealthSamplerGuard {
    fn new(health: PublicationHealth) -> Self {
        Self {
            reader: Arc::new(Mutex::new(None)),
            health,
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
        *self.reader.lock().unwrap() = Some(Box::new(move || {
            let key = only(
                catalog
                    .snapshot()
                    .video
                    .renditions
                    .into_iter()
                    .filter_map(|(key, config)| config.enabled.then_some(key)),
            )?;
            let sent = catalog.sent(&key)?;
            Some(PublisherSample {
                track_key: Some(key),
                frames: sent.frames,
                bytes: sent.bytes,
                keyframes: sent.keyframes,
                skipped: sent.skipped,
                target_bitrate_bps: sent.bitrate,
                grant_bps: publication.grant().map(|rate| rate.as_bps()),
                transport: read_transport(monitor.as_ref()),
            })
        }));
        if self.task.is_none() {
            let reader = Arc::downgrade(&self.reader);
            let health = self.health.clone();
            self.task = Some(tokio::spawn(async move {
                let origin = Instant::now();
                let mut prev = Duration::ZERO;
                let mut tick = tokio::time::interval(Duration::from_secs(1));
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                tick.tick().await;
                loop {
                    tick.tick().await;
                    let Some(slot) = reader.upgrade() else {
                        return;
                    };
                    let sample = slot.lock().unwrap().as_ref().and_then(|read| read());
                    let now = origin.elapsed();
                    let Some(sample) = sample else {
                        prev = now;
                        continue;
                    };
                    let limits = health.limits();
                    health.observe(&PublisherWindowInput {
                        start: prev,
                        end: now,
                        age: Duration::ZERO,
                        demand_active: true,
                        track_key: sample.track_key,
                        frames: sample.frames,
                        bytes: sample.bytes,
                        keyframes: sample.keyframes,
                        skipped: sample.skipped,
                        target_bitrate_bps: sample.target_bitrate_bps,
                        grant_bps: sample.grant_bps,
                        encode_time_overloaded: false,
                        send_limit: limits.send_limit,
                        published_size: limits.published_size,
                        transport: sample.transport,
                    });
                    prev = now;
                }
            }));
        }
    }

    fn set_idle(&mut self) {
        // Release the catalog clone synchronously before returning to catalog.finish().
        *self.reader.lock().unwrap() = None;
        self.health.reset(Reset::NoDemand);
    }
}

impl Drop for HealthSamplerGuard {
    fn drop(&mut self) {
        *self.reader.lock().unwrap() = None;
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
