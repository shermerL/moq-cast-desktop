//! Choose the uplink budget once, before opening the audio and video tracks of a share.

use std::{
    future::Future,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use moq_net::{
    bandwidth::{Allocator, Consumer, Producer, Rate, Reservation},
    track::Demand,
};
use tokio::sync::watch;

use super::{NearbyPeers, PublishBandwidthSource, PublishTarget};
use crate::video_format::VideoFormat;

pub(crate) type VideoTrackUpdate = Option<(Demand, Rate)>;
type AudioTrackUpdate = Option<(u64, Demand, Rate)>;

/// Per-share bandwidth ownership for Relay (single fixed uplink) or Nearby (dynamic peer set).
pub(crate) enum PublishBandwidth {
    Relay(Allocator),
    Nearby(NearbyBandwidth),
}

/// Video-side inputs wired into `moq_video::encode::Capture`.
#[allow(dead_code)]
pub(crate) struct VideoBandwidth {
    pub(crate) allocator: Allocator,
    pub(crate) track_observer: Option<watch::Sender<VideoTrackUpdate>>,
}

/// Audio-side handle used to reserve audio bitrate once per `moq_audio::encode::Producer`.
#[derive(Clone)]
#[allow(dead_code)]
pub(crate) enum AudioBandwidth {
    Relay(Allocator),
    Nearby(NearbyAudioRegistrar),
}

/// Registers the active Nearby audio track with the dynamic budget bridge.
#[derive(Clone)]
#[allow(dead_code)]
pub(crate) struct NearbyAudioRegistrar {
    tx: watch::Sender<AudioTrackUpdate>,
    next_id: Arc<AtomicU64>,
}

/// RAII reservation guard released when audio publishing stops, fails, or is cancelled.
#[allow(dead_code)]
pub(crate) struct AudioBudgetGuard {
    inner: AudioGuardInner,
}

#[allow(dead_code)]
enum AudioGuardInner {
    Relay(Reservation),
    Nearby {
        tx: watch::Sender<AudioTrackUpdate>,
        id: u64,
    },
}

impl Drop for AudioBudgetGuard {
    fn drop(&mut self) {
        if let AudioGuardInner::Nearby { tx, id } = &self.inner {
            tx.send_if_modified(|current| {
                if matches!(current, Some((current_id, _, _)) if *current_id == *id) {
                    *current = None;
                    true
                } else {
                    false
                }
            });
        }
    }
}

impl AudioBandwidth {
    #[allow(dead_code)]
    pub(crate) fn reserve(&self, demand: Demand, bitrate: Rate) -> AudioBudgetGuard {
        match self {
            Self::Relay(uplink) => AudioBudgetGuard {
                inner: AudioGuardInner::Relay(uplink.reserve(&demand, bitrate)),
            },
            Self::Nearby(registrar) => {
                let id = registrar.next_id.fetch_add(1, Ordering::Relaxed);
                registrar.tx.send_replace(Some((id, demand, bitrate)));
                AudioBudgetGuard {
                    inner: AudioGuardInner::Nearby {
                        tx: registrar.tx.clone(),
                        id,
                    },
                }
            }
        }
    }
}

/// Lazily constructed Nearby dynamic budget bridge; driven inline while the share runs.
pub(crate) struct NearbyBandwidth {
    video_allocator: Allocator,
    video_tx: watch::Sender<VideoTrackUpdate>,
    audio: NearbyAudioRegistrar,
    bridge: NearbyBridge,
}

impl NearbyBandwidth {
    fn new(peers: NearbyPeers) -> Self {
        let video_bridge = Producer::new();
        let video_allocator = Allocator::new(video_bridge.consume());
        let (video_tx, video_rx) = watch::channel(None);
        let (audio_tx, audio_rx) = watch::channel(None);
        Self {
            video_allocator,
            video_tx,
            audio: NearbyAudioRegistrar {
                tx: audio_tx,
                next_id: Arc::new(AtomicU64::new(1)),
            },
            bridge: NearbyBridge {
                peers,
                video_bridge,
                video_rx,
                audio_rx,
            },
        }
    }
}

impl PublishBandwidth {
    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) fn nearby_for_test(peers: NearbyPeers) -> Self {
        Self::Nearby(NearbyBandwidth::new(peers))
    }

    #[allow(dead_code)]
    pub(crate) fn into_parts(self) -> (VideoBandwidth, AudioBandwidth, Option<NearbyBridge>) {
        match self {
            Self::Relay(uplink) => (
                VideoBandwidth {
                    allocator: uplink.clone(),
                    track_observer: None,
                },
                AudioBandwidth::Relay(uplink),
                None,
            ),
            Self::Nearby(nearby) => (
                VideoBandwidth {
                    allocator: nearby.video_allocator,
                    track_observer: Some(nearby.video_tx),
                },
                AudioBandwidth::Nearby(nearby.audio),
                Some(nearby.bridge),
            ),
        }
    }
}

/// Tracks active Nearby connections and projects the active video share onto a stable bridge.
pub(crate) struct NearbyBridge {
    peers: NearbyPeers,
    video_bridge: Producer,
    video_rx: watch::Receiver<VideoTrackUpdate>,
    audio_rx: watch::Receiver<AudioTrackUpdate>,
}

impl NearbyBridge {
    #[allow(dead_code)]
    pub(crate) async fn run(mut self) {
        let mut peers_open = true;
        let mut video_open = true;
        let mut audio_open = true;

        let mut conns = self.peers.borrow_and_update();
        let mut video_track = self.video_rx.borrow_and_update().clone();
        let mut audio_track = self.audio_rx.borrow_and_update().clone();

        let mut audio_reservation: Option<Reservation> = None;
        let mut video_reservation: Option<Reservation> = None;
        let mut video_grant: Option<Consumer> = None;

        rebuild_reservations(
            &conns,
            &video_track,
            &audio_track,
            &mut audio_reservation,
            &mut video_reservation,
            &mut video_grant,
            &self.video_bridge,
        );

        loop {
            if (!peers_open && conns.is_empty()) || (!video_open && !audio_open) {
                break;
            }
            tokio::select! {
                biased;
                changed = self.peers.changed(), if peers_open => {
                    match changed {
                        Ok(()) => {
                            conns = self.peers.borrow_and_update();
                        }
                        Err(_) => {
                            peers_open = false;
                            conns = Arc::from([]);
                        }
                    }
                    rebuild_reservations(
                        &conns,
                        &video_track,
                        &audio_track,
                        &mut audio_reservation,
                        &mut video_reservation,
                        &mut video_grant,
                        &self.video_bridge,
                    );
                }
                changed = self.video_rx.changed(), if video_open => {
                    match changed {
                        Ok(()) => {
                            video_track = self.video_rx.borrow_and_update().clone();
                        }
                        Err(_) => {
                            video_open = false;
                            video_track = None;
                        }
                    }
                    rebuild_reservations(
                        &conns,
                        &video_track,
                        &audio_track,
                        &mut audio_reservation,
                        &mut video_reservation,
                        &mut video_grant,
                        &self.video_bridge,
                    );
                }
                changed = self.audio_rx.changed(), if audio_open => {
                    match changed {
                        Ok(()) => {
                            audio_track = self.audio_rx.borrow_and_update().clone();
                        }
                        Err(_) => {
                            audio_open = false;
                            audio_track = None;
                        }
                    }
                    rebuild_reservations(
                        &conns,
                        &video_track,
                        &audio_track,
                        &mut audio_reservation,
                        &mut video_reservation,
                        &mut video_grant,
                        &self.video_bridge,
                    );
                }
                update = async { video_grant.as_mut().unwrap().changed().await }, if video_grant.is_some() => {
                    match update {
                        Ok(rate) => {
                            let _ = self.video_bridge.set(rate);
                        }
                        Err(_) => {
                            // All currently tracked connection estimates ended; hold current
                            // target until peer updates provide a live estimate.
                            video_grant = None;
                            let _ = self.video_bridge.set(None);
                        }
                    }
                }
            }
        }

        drop((video_grant, video_reservation, audio_reservation, conns));
        let _ = self.video_bridge.set(None);
    }
}

#[allow(dead_code)]
fn rebuild_reservations(
    conns: &[Allocator],
    video_track: &VideoTrackUpdate,
    audio_track: &AudioTrackUpdate,
    audio_reservation: &mut Option<Reservation>,
    video_reservation: &mut Option<Reservation>,
    video_grant: &mut Option<Consumer>,
    video_bridge: &Producer,
) {
    // Release old claims before taking new ones so connections never briefly double-reserve.
    *video_grant = None;
    *video_reservation = None;
    *audio_reservation = None;

    if conns.is_empty() || (video_track.is_none() && audio_track.is_none()) {
        let _ = video_bridge.set(None);
        return;
    }

    let lowest = Allocator::lowest(conns.iter().cloned());
    if let Some((_, demand, bitrate)) = audio_track {
        *audio_reservation = Some(lowest.reserve(demand, *bitrate));
    }
    if let Some((demand, ceiling)) = video_track {
        let reservation = lowest.reserve(demand, *ceiling);
        let consumer = reservation.consume();
        // Seed and follow the same fresh consumer from an explicit unknown (`None`) state.
        // Its first `changed().await` immediately emits any known estimate, while an estimate
        // cleared to `None` before that poll cannot leave a stale prior rate in `video_bridge`.
        let _ = video_bridge.set(None);
        *video_grant = Some(consumer);
        *video_reservation = Some(reservation);
    } else {
        let _ = video_bridge.set(None);
    }
}

/// Drive the optional Nearby budget bridge alongside the share future, dropping all
/// reservations synchronously when the share ends or is cancelled.
#[allow(dead_code)]
pub(crate) async fn drive_bridge<F: Future>(bridge: Option<NearbyBridge>, work: F) -> F::Output {
    let Some(bridge) = bridge else {
        return work.await;
    };
    tokio::pin!(work);
    tokio::select! {
        biased;
        result = &mut work => result,
        () = bridge.run() => work.await,
    }
}

impl PublishTarget {
    pub(crate) fn with_sharing(
        mut self,
        sharing: Option<crate::nearby_quality::link::sharing::Sharing>,
    ) -> Self {
        self.sharing = sharing.filter(|slot| slot.origin().node() == self.origin.node());
        self
    }

    pub(crate) fn nearby(origin: moq_net::origin::Producer, peers: NearbyPeers) -> Self {
        Self {
            origin,
            sharing: None,
            bandwidth: PublishBandwidthSource::Nearby(peers),
            monitor: None,
        }
    }

    fn nearby_rate_control() -> Option<std::ffi::OsString> {
        std::env::var_os("MOQCAST_NEARBY_ADAPTIVE_BITRATE")
    }

    /// Only the fixed-rate Nearby H.264 sender can offer a second track.
    pub(crate) fn dual_requested(format: VideoFormat) -> bool {
        format == VideoFormat::H264
            && crate::nearby_quality::link::sharing::Sharing::requested()
            && Self::nearby_rate_control().as_deref() != Some("1".as_ref())
    }

    pub(crate) fn video_bandwidth(&self, format: VideoFormat) -> Option<PublishBandwidth> {
        match &self.bandwidth {
            PublishBandwidthSource::Relay(uplink) => {
                let enabled = std::env::var_os("MOQCAST_RELAY_ADAPTIVE_BITRATE");
                let bandwidth = adaptive_relay(uplink, format, enabled.as_deref());
                tracing::info!(adaptive = bandwidth.is_some(), "relay video rate control");
                bandwidth
            }
            PublishBandwidthSource::Nearby(peers) => {
                let enabled = Self::nearby_rate_control();
                let bandwidth = adaptive_nearby(peers, format, enabled.as_deref());
                tracing::info!(adaptive = bandwidth.is_some(), "nearby video rate control");
                bandwidth
            }
        }
    }
}

fn adaptive_relay(
    uplink: &Allocator,
    format: VideoFormat,
    enabled: Option<&std::ffi::OsStr>,
) -> Option<PublishBandwidth> {
    (format == VideoFormat::H264 && enabled == Some("1".as_ref()))
        .then(|| PublishBandwidth::Relay(uplink.clone()))
}

fn adaptive_nearby(
    peers: &NearbyPeers,
    format: VideoFormat,
    enabled: Option<&std::ffi::OsStr>,
) -> Option<PublishBandwidth> {
    (format == VideoFormat::H264 && enabled == Some("1".as_ref()))
        .then(|| PublishBandwidth::Nearby(NearbyBandwidth::new(peers.clone())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::relay::{AllocatorGuard, NearbyAllocators};
    use std::time::Duration;

    fn bps(value: u64) -> Rate {
        Rate::from_bps(value)
    }

    /// Real in-memory MoQ session pair whose publisher-side allocator carries a controlled
    /// bandwidth estimate and a distinct session audience.
    struct MemoryPeer {
        estimate: Producer,
        allocator: Allocator,
        remote_origin: moq_net::origin::Producer,
        tasks: Vec<tokio::task::JoinHandle<()>>,
        _sessions: (moq_net::Session, moq_net::Session),
    }

    impl MemoryPeer {
        async fn connect(
            publish_origin: &moq_net::origin::Producer,
            initial_bps: Option<u64>,
            outbound: bool,
        ) -> Self {
            let estimate = Producer::new();
            estimate.set(initial_bps.map(bps)).unwrap();
            let allocator = Allocator::new(estimate.consume());
            let (remote_origin, remote_driver) = moq_net::origin::Producer::new(Default::default());
            let (side_a, side_b) = moq_net::transport::memory::pair(Default::default());
            let mut tasks = vec![tokio::spawn(async move {
                let _ = moq_net::clock::run(remote_driver).await;
            })];
            let now = moq_net::clock::Instant::now();
            let (pub_session, sub_session) = if outbound {
                let client = moq_net::Client::new()
                    .with_publisher(publish_origin)
                    .with_allocator(allocator.clone());
                let server = moq_net::Server::new().with_subscriber(remote_origin.clone());
                let (srv_tx, srv_rx) = tokio::sync::oneshot::channel();
                tasks.push(tokio::spawn(async move {
                    let (session, driver) = server.accept(now, side_b).await.unwrap();
                    let _ = srv_tx.send(session);
                    let _ = moq_net::clock::run(driver).await;
                }));
                let (c_session, c_driver) = client.connect(now, side_a).await.unwrap();
                tasks.push(tokio::spawn(async move {
                    let _ = moq_net::clock::run(c_driver).await;
                }));
                let s_session = srv_rx.await.unwrap();
                (c_session, s_session)
            } else {
                let server = moq_net::Server::new()
                    .with_publisher(publish_origin)
                    .with_allocator(allocator.clone());
                let client = moq_net::Client::new().with_subscriber(remote_origin.clone());
                let (cli_tx, cli_rx) = tokio::sync::oneshot::channel();
                tasks.push(tokio::spawn(async move {
                    let (session, driver) = client.connect(now, side_b).await.unwrap();
                    let _ = cli_tx.send(session);
                    let _ = moq_net::clock::run(driver).await;
                }));
                let (s_session, s_driver) = server.accept(now, side_a).await.unwrap();
                tasks.push(tokio::spawn(async move {
                    let _ = moq_net::clock::run(s_driver).await;
                }));
                let c_session = cli_rx.await.unwrap();
                (s_session, c_session)
            };
            Self {
                estimate,
                allocator,
                remote_origin,
                tasks,
                _sessions: (pub_session, sub_session),
            }
        }

        async fn open_broadcast(&self, path: &str) -> moq_net::broadcast::Consumer {
            let consumer = self.remote_origin.consume();
            let mut routes = consumer.routes();
            loop {
                let event = tokio::time::timeout(Duration::from_secs(5), routes.next())
                    .await
                    .expect("route announcement timeout")
                    .expect("route stream ended");
                if event.announce.prefix.as_str() == path && event.announce.route.available() {
                    return consumer
                        .request(path, event.announce.route.identity().clone())
                        .await
                        .unwrap();
                }
            }
        }

        async fn subscribe_track(
            broadcast: &moq_net::broadcast::Consumer,
            name: &str,
        ) -> moq_net::track::Subscriber {
            broadcast
                .track(name)
                .unwrap()
                .subscribe(None)
                .await
                .unwrap()
        }
    }

    impl Drop for MemoryPeer {
        fn drop(&mut self) {
            for task in self.tasks.drain(..) {
                task.abort();
            }
        }
    }

    async fn wait_rate(consumer: &mut Consumer, expected: Option<Rate>) {
        if consumer.peek() == expected {
            return;
        }
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match consumer.changed().await {
                    Ok(rate) if rate == expected => return,
                    Ok(_) => continue,
                    Err(error) => {
                        panic!("bandwidth consumer closed waiting for {expected:?}: {error}")
                    }
                }
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "timed out waiting for rate {expected:?}, current={:?}",
                consumer.peek()
            )
        });
    }

    #[test]
    fn nearby_and_relay_types_are_send() {
        fn assert_send<T: Send>() {}
        assert_send::<NearbyAllocators>();
        assert_send::<NearbyPeers>();
        assert_send::<AllocatorGuard>();
        assert_send::<PublishBandwidth>();
        assert_send::<VideoBandwidth>();
        assert_send::<AudioBandwidth>();
        assert_send::<AudioBudgetGuard>();
        assert_send::<NearbyBridge>();
        fn assert_future_send<F: Future + Send>(_: &F) {}
        let peers = NearbyPeers::empty();
        let (_, _, bridge) = PublishBandwidth::Nearby(NearbyBandwidth::new(peers)).into_parts();
        let fut = drive_bridge(bridge, async {});
        assert_future_send(&fut);
    }

    #[test]
    fn only_opted_in_h264_routes_enable_adaptive_rate_control() {
        let estimate = Producer::new();
        let uplink = Allocator::new(estimate.consume());
        let allocators = NearbyAllocators::default();
        let _guard = allocators.insert_outbound("peer-a".into(), 1, uplink.clone());
        let peers = allocators.subscribe();
        let on = Some("1".as_ref());

        // Relay gating.
        assert!(adaptive_relay(&uplink, VideoFormat::H264, None).is_none());
        assert!(adaptive_relay(&uplink, VideoFormat::H264, Some("0".as_ref())).is_none());
        assert!(adaptive_relay(&uplink, VideoFormat::H264, Some("true".as_ref())).is_none());
        for format in VideoFormat::FORMATS {
            let selected = adaptive_relay(&uplink, *format, on);
            assert_eq!(
                matches!(selected, Some(PublishBandwidth::Relay(_))),
                *format == VideoFormat::H264
            );
        }

        // Nearby gating.
        assert!(adaptive_nearby(&peers, VideoFormat::H264, None).is_none());
        assert!(adaptive_nearby(&peers, VideoFormat::H264, Some("0".as_ref())).is_none());
        assert!(adaptive_nearby(&peers, VideoFormat::H264, Some("true".as_ref())).is_none());
        for format in VideoFormat::FORMATS {
            let selected = adaptive_nearby(&peers, *format, on);
            assert_eq!(
                matches!(selected, Some(PublishBandwidth::Nearby(_))),
                *format == VideoFormat::H264
            );
        }

        // Disabled targets never demand an estimate.
        let (origin, _driver) = moq_net::origin::Producer::new(Default::default());
        let target = PublishTarget::nearby(origin, peers);
        assert!(matches!(
            target.bandwidth,
            PublishBandwidthSource::Nearby(_)
        ));
        assert!(!estimate.demand().wanted());
    }

    #[test]
    fn relay_audio_and_video_share_one_budget_only_while_subscribed() {
        let estimate = Producer::new();
        let link = Allocator::new(estimate.consume());
        let (video_bw, audio_bw, bridge) =
            adaptive_relay(&link, VideoFormat::H264, Some("1".as_ref()))
                .unwrap()
                .into_parts();
        assert!(bridge.is_none());
        assert!(video_bw.track_observer.is_none());
        let broadcast = moq_net::broadcast::Info::new().produce();
        let video = broadcast
            .create_track("video", moq_net::track::Info::default().with_priority(60))
            .unwrap();
        let audio = broadcast
            .create_track("audio", moq_net::track::Info::default().with_priority(80))
            .unwrap();
        let _viewer = video.subscribe(None);
        let video_claim = video_bw.allocator.reserve(&video.demand(), bps(4_000_000));
        assert_eq!(video_claim.rate(), None);
        estimate.set(Some(bps(2_000_000))).unwrap();
        let audio_guard = audio_bw.reserve(audio.demand(), bps(96_000));
        assert_eq!(video_claim.rate(), Some(bps(2_000_000)));
        let listener = audio.subscribe(None);
        assert_eq!(video_claim.rate(), Some(bps(1_904_000)));
        // Even a very small budget should go to the higher-priority track first.
        estimate.set(Some(bps(80_000))).unwrap();
        assert_eq!(video_claim.rate(), Some(bps(0)));
        estimate.set(Some(bps(2_000_000))).unwrap();
        drop(listener);
        assert_eq!(video_claim.rate(), Some(bps(2_000_000)));
        let _listener = audio.subscribe(None);
        assert_eq!(video_claim.rate(), Some(bps(1_904_000)));
        drop(audio_guard);
        assert_eq!(video_claim.rate(), Some(bps(2_000_000)));
        estimate.set(None).unwrap();
        assert_eq!(video_claim.rate(), None);
        drop(video_claim);
        assert!(!estimate.demand().wanted());
    }

    #[test]
    fn outbound_generation_isolation_and_mixed_inbound_lifecycle() {
        let allocators = NearbyAllocators::default();
        let peers = allocators.subscribe();
        assert_eq!(peers.len(), 0);

        let e1 = Producer::new();
        let e2 = Producer::new();
        let e3 = Producer::new();
        let g1 = allocators.insert_outbound("peer-a".into(), 1, Allocator::new(e1.consume()));
        assert_eq!(peers.len(), 1);

        // Reconnect bumps generation for the same peer.
        let g2 = allocators.insert_outbound("peer-a".into(), 2, Allocator::new(e2.consume()));
        assert_eq!(peers.len(), 1);

        // Dropping old generation guard or explicit stale removal must not evict generation 2.
        allocators.remove_outbound("peer-a", 1);
        drop(g1);
        assert_eq!(peers.len(), 1);

        // Stale older generation cannot overwrite newer generation.
        let stale = allocators.insert_outbound("peer-a".into(), 1, Allocator::new(e1.consume()));
        drop(stale);
        assert_eq!(peers.len(), 1);

        // Inbound session coexists with outbound session.
        let g_in = allocators.insert_inbound(7, Allocator::new(e3.consume()));
        assert_eq!(peers.len(), 2);

        // Removing inbound leaves outbound intact.
        drop(g_in);
        assert_eq!(peers.len(), 1);

        // Removing current outbound empties the pool.
        drop(g2);
        assert_eq!(peers.len(), 0);

        // Clear removes both outbound and inbound at once.
        let _a = allocators.insert_outbound("peer-b".into(), 3, Allocator::new(e1.consume()));
        let _b = allocators.insert_inbound(9, Allocator::new(e2.consume()));
        assert_eq!(peers.len(), 2);
        allocators.clear();
        assert_eq!(peers.len(), 0);
        allocators.remove_inbound(9);
        assert_eq!(peers.len(), 0);
    }

    #[tokio::test]
    async fn nearby_bridge_follows_watching_peers_excludes_idle_and_recovers_on_leave() {
        let (origin, origin_driver) = moq_net::origin::Producer::new(Default::default());
        let origin_task = tokio::spawn(async move {
            let _ = moq_net::clock::run(origin_driver).await;
        });
        let route = origin.route("screen", Default::default()).unwrap();
        let broadcast = route.broadcast();
        let video = broadcast
            .create_track(
                "video.avc3",
                moq_net::track::Info::default().with_priority(60),
            )
            .unwrap();

        let allocators = NearbyAllocators::default();
        let peers = allocators.subscribe();
        let (video_bw, _audio_bw, bridge) =
            adaptive_nearby(&peers, VideoFormat::H264, Some("1".as_ref()))
                .unwrap()
                .into_parts();
        let video_tx = video_bw.track_observer.unwrap();
        // Video producer reserves ONCE on the stable allocator for the entire share.
        let stable_video_claim = video_bw.allocator.reserve(&video.demand(), bps(4_000_000));
        let mut observed = stable_video_claim.consume();

        let bridge_task = tokio::spawn(bridge.unwrap().run());
        video_tx.send_replace(Some((video.demand(), bps(4_000_000))));

        // 0 connections -> None (never Rate::ZERO).
        tokio::task::yield_now().await;
        assert_eq!(stable_video_claim.rate(), None);

        // 1 fast outbound peer connects and subscribes; 1 slow idle inbound peer connects without subscribing.
        let fast = MemoryPeer::connect(&origin, Some(8_000_000), true).await;
        let idle = MemoryPeer::connect(&origin, Some(500_000), false).await;
        let fast_guard = allocators.insert_outbound("fast".into(), 1, fast.allocator.clone());
        let _idle_guard = allocators.insert_inbound(1, idle.allocator.clone());

        let fast_broadcast = fast.open_broadcast("screen").await;
        let _fast_video = MemoryPeer::subscribe_track(&fast_broadcast, "video.avc3").await;
        wait_rate(&mut observed, Some(bps(4_000_000))).await;

        // Idle peer estimate drops further -> fast viewer must stay at 4 Mbps.
        idle.estimate.set(Some(bps(200_000))).unwrap();
        tokio::task::yield_now().await;
        assert_eq!(stable_video_claim.rate(), Some(bps(4_000_000)));

        // Late slow inbound peer joins and subscribes -> budget drops to slow peer's 1.5 Mbps
        // while keeping the exact same `stable_video_claim` / `video_bridge`.
        let slow = MemoryPeer::connect(&origin, Some(1_500_000), false).await;
        let slow_guard = allocators.insert_inbound(2, slow.allocator.clone());
        let slow_broadcast = slow.open_broadcast("screen").await;
        let slow_video = MemoryPeer::subscribe_track(&slow_broadcast, "video.avc3").await;
        wait_rate(&mut observed, Some(bps(1_500_000))).await;

        // Slow peer unsubscribes while staying connected -> recovers to fast peer's 4 Mbps.
        drop(slow_video);
        wait_rate(&mut observed, Some(bps(4_000_000))).await;

        // Slow peer resubscribes, then disconnects -> drops to 1.5 Mbps then recovers to 4 Mbps.
        let _slow_video = MemoryPeer::subscribe_track(&slow_broadcast, "video.avc3").await;
        wait_rate(&mut observed, Some(bps(1_500_000))).await;
        drop(slow_guard);
        drop(slow);
        wait_rate(&mut observed, Some(bps(4_000_000))).await;

        // Watching peer loses its estimate -> bridge reports None (hold rate, never Rate::ZERO).
        fast.estimate.set(None).unwrap();
        wait_rate(&mut observed, None).await;

        // Restore estimate, then remove all peers -> bridge reports None (never Rate::ZERO).
        fast.estimate.set(Some(bps(3_000_000))).unwrap();
        wait_rate(&mut observed, Some(bps(3_000_000))).await;
        drop(fast_guard);
        allocators.clear();
        wait_rate(&mut observed, None).await;

        // Stopping the bridge releases all upstream estimate demands.
        drop((video_tx, _audio_bw));
        bridge_task.await.unwrap();
        assert!(!fast.estimate.demand().wanted());
        assert!(!idle.estimate.demand().wanted());

        drop((
            _fast_video,
            fast_broadcast,
            fast,
            idle,
            observed,
            stable_video_claim,
            video,
            route,
        ));
        origin_task.abort();
    }

    #[tokio::test]
    async fn nearby_bridge_prioritizes_audio_without_double_deduction_and_handles_track_switch() {
        let (origin, origin_driver) = moq_net::origin::Producer::new(Default::default());
        let origin_task = tokio::spawn(async move {
            let _ = moq_net::clock::run(origin_driver).await;
        });
        let route = origin.route("screen", Default::default()).unwrap();
        let broadcast = route.broadcast();
        let video_v1 = broadcast
            .create_track("0.avc3", moq_net::track::Info::default().with_priority(60))
            .unwrap();
        let audio = broadcast
            .create_track("0.opus", moq_net::track::Info::default().with_priority(80))
            .unwrap();

        let allocators = NearbyAllocators::default();
        let peers = allocators.subscribe();
        let (video_bw, audio_bw, bridge) =
            adaptive_nearby(&peers, VideoFormat::H264, Some("1".as_ref()))
                .unwrap()
                .into_parts();
        let video_tx = video_bw.track_observer.unwrap();
        let stable_video_claim = video_bw
            .allocator
            .reserve(&video_v1.demand(), bps(4_000_000));
        let mut observed = stable_video_claim.consume();

        let bridge_task = tokio::spawn(bridge.unwrap().run());
        video_tx.send_replace(Some((video_v1.demand(), bps(4_000_000))));

        let peer = MemoryPeer::connect(&origin, Some(2_000_000), true).await;
        let _peer_guard = allocators.insert_outbound("peer".into(), 1, peer.allocator.clone());
        let remote = peer.open_broadcast("screen").await;
        let _video_sub_v1 = MemoryPeer::subscribe_track(&remote, "0.avc3").await;
        wait_rate(&mut observed, Some(bps(2_000_000))).await;

        // Register audio at 96 kbps (priority 80). Unsubscribed audio deducts nothing.
        let audio_guard = audio_bw.reserve(audio.demand(), bps(96_000));
        tokio::task::yield_now().await;
        assert_eq!(stable_video_claim.rate(), Some(bps(2_000_000)));

        // Subscribed audio deducts 96 kbps ONCE (2_000_000 - 96_000 = 1_904_000, not 1_808_000).
        let audio_sub = MemoryPeer::subscribe_track(&remote, "0.opus").await;
        wait_rate(&mut observed, Some(bps(1_904_000))).await;

        // Unsubscribing audio gives the full 2 Mbps back to video.
        drop(audio_sub);
        wait_rate(&mut observed, Some(bps(2_000_000))).await;

        // Resubscribe audio, then drop the audio guard (audio stopped/failed) -> full 2 Mbps back.
        let _audio_sub = MemoryPeer::subscribe_track(&remote, "0.opus").await;
        wait_rate(&mut observed, Some(bps(1_904_000))).await;
        drop(audio_guard);
        wait_rate(&mut observed, Some(bps(2_000_000))).await;

        // Track switch (follow_track): new video track takes over reservation cleanly.
        let video_v2 = broadcast
            .create_track("1.avc3", moq_net::track::Info::default().with_priority(60))
            .unwrap();
        let _video_sub_v2 = MemoryPeer::subscribe_track(&remote, "1.avc3").await;
        // Move the local producer reservation to v2 and report the new demand to the bridge.
        drop(observed);
        drop(stable_video_claim);
        let stable_video_claim_v2 = video_bw
            .allocator
            .reserve(&video_v2.demand(), bps(3_000_000));
        let mut observed_v2 = stable_video_claim_v2.consume();
        video_tx.send_replace(Some((video_v2.demand(), bps(3_000_000))));
        // Add a slower peer subscribed only to v2 to prove the bridge switched to v2's demand.
        let slow = MemoryPeer::connect(&origin, Some(1_200_000), false).await;
        let _slow_guard = allocators.insert_inbound(1, slow.allocator.clone());
        let slow_remote = slow.open_broadcast("screen").await;
        let _slow_sub_v2 = MemoryPeer::subscribe_track(&slow_remote, "1.avc3").await;
        wait_rate(&mut observed_v2, Some(bps(1_200_000))).await;

        // End of share via drive_bridge cancellation/drop immediately releases all reservations.
        bridge_task.abort();
        let _ = bridge_task.await;
        assert!(!peer.estimate.demand().wanted());
        assert!(!slow.estimate.demand().wanted());

        drop((
            _slow_sub_v2,
            slow_remote,
            slow,
            _video_sub_v2,
            _video_sub_v1,
            _audio_sub,
            remote,
            peer,
            observed_v2,
            stable_video_claim_v2,
            video_v2,
            video_v1,
            audio,
            route,
        ));
        origin_task.abort();
    }

    #[tokio::test]
    async fn rebuild_does_not_retain_stale_rate_when_estimate_clears_before_first_poll() {
        let (origin, origin_driver) = moq_net::origin::Producer::new(Default::default());
        let origin_task = tokio::spawn(async move {
            let _ = moq_net::clock::run(origin_driver).await;
        });
        let route = origin.route("screen", Default::default()).unwrap();
        let broadcast = route.broadcast().clone();
        let video = broadcast
            .create_track("0.avc3", moq_net::track::Info::default().with_priority(60))
            .unwrap();
        route.announce().unwrap();

        let peer = MemoryPeer::connect(&origin, Some(2_000_000), true).await;
        let remote = peer.open_broadcast("screen").await;
        let _video_sub = MemoryPeer::subscribe_track(&remote, "0.avc3").await;

        let video_bridge = Producer::new();
        let bridge_claim =
            Allocator::new(video_bridge.consume()).reserve(&video.demand(), bps(4_000_000));
        let _ = video_bridge.set(Some(bps(2_000_000)));
        assert_eq!(bridge_claim.rate(), Some(bps(2_000_000)));

        let mut audio_res = None;
        let mut video_res = None;
        let mut video_grant = None;
        let conns = vec![peer.allocator.clone()];
        let video_track = Some((video.demand(), bps(4_000_000)));
        rebuild_reservations(
            &conns,
            &video_track,
            &None,
            &mut audio_res,
            &mut video_res,
            &mut video_grant,
            &video_bridge,
        );

        // Estimate clears right after rebuild and before the fresh consumer is first polled.
        let _ = peer.estimate.set(None);
        assert_eq!(
            bridge_claim.rate(),
            None,
            "rebuild must not leave a stale prior rate when the estimate clears before first poll"
        );
        // Once a fresh estimate arrives later, the same consumer still observes and emits it.
        let _ = peer.estimate.set(Some(bps(1_500_000)));
        let next = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            video_grant.as_mut().unwrap().changed(),
        )
        .await
        .expect("fresh estimate must wake rebuilt consumer")
        .unwrap();
        assert_eq!(next, Some(bps(1_500_000)));

        drop((
            bridge_claim,
            video_grant,
            video_res,
            audio_res,
            _video_sub,
            remote,
            peer,
            video,
            route,
        ));
        origin_task.abort();
    }

    #[tokio::test]
    async fn drive_bridge_releases_estimate_demand_on_cancel_and_normal_completion() {
        let (origin, origin_driver) = moq_net::origin::Producer::new(Default::default());
        let origin_task = tokio::spawn(async move {
            let _ = moq_net::clock::run(origin_driver).await;
        });
        let route = origin.route("screen", Default::default()).unwrap();
        let broadcast = route.broadcast().clone();
        let video = broadcast
            .create_track("0.avc3", moq_net::track::Info::default().with_priority(60))
            .unwrap();
        route.announce().unwrap();

        let peer = MemoryPeer::connect(&origin, Some(2_000_000), true).await;
        let remote = peer.open_broadcast("screen").await;
        let _video_sub = MemoryPeer::subscribe_track(&remote, "0.avc3").await;

        // Case 1: dropping `drive_bridge` while inner work is Pending releases estimate demand.
        {
            let allocators = NearbyAllocators::default();
            let _guard = allocators.insert_outbound("peer".into(), 1, peer.allocator.clone());
            let (video_bw, _audio_bw, bridge) =
                PublishBandwidth::Nearby(NearbyBandwidth::new(allocators.subscribe())).into_parts();
            let video_tx = video_bw.track_observer.unwrap();
            let claim = video_bw.allocator.reserve(&video.demand(), bps(4_000_000));
            let mut observed = claim.consume();
            video_tx.send_replace(Some((video.demand(), bps(4_000_000))));

            let mut driven = Box::pin(drive_bridge(bridge, std::future::pending::<()>()));
            tokio::select! {
                _ = &mut driven => unreachable!("pending work never completes"),
                _ = wait_rate(&mut observed, Some(bps(2_000_000))) => {}
            }
            assert!(peer.estimate.demand().wanted());
            drop(driven);
            assert!(
                !peer.estimate.demand().wanted(),
                "cancelling drive_bridge must immediately release estimate demand"
            );
        }

        // Case 2: normal completion of inner work inside `drive_bridge` releases estimate demand.
        {
            let allocators = NearbyAllocators::default();
            let _guard = allocators.insert_outbound("peer".into(), 2, peer.allocator.clone());
            let (video_bw, _audio_bw, bridge) =
                PublishBandwidth::Nearby(NearbyBandwidth::new(allocators.subscribe())).into_parts();
            let video_tx = video_bw.track_observer.unwrap();
            let claim = video_bw.allocator.reserve(&video.demand(), bps(4_000_000));
            let mut observed = claim.consume();
            video_tx.send_replace(Some((video.demand(), bps(4_000_000))));

            let output = drive_bridge(bridge, async move {
                wait_rate(&mut observed, Some(bps(2_000_000))).await;
                42u32
            })
            .await;
            assert_eq!(output, 42);
            assert!(
                !peer.estimate.demand().wanted(),
                "normal completion of drive_bridge must release estimate demand"
            );
        }

        drop((_video_sub, remote, peer, video, route));
        origin_task.abort();
    }
}
