//! Observe existing connections without changing media or dial policy.

use moq_tokio::{Connection, connection::Phase};
use moqcast_lan_state::bandwidth::{Observation, Sample};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

// Listener-local inbound IDs and outbound generations can restart after Nearby Off.
static NEXT_OBSERVATION: AtomicU64 = AtomicU64::new(1);

fn read(
    send: Option<&moq_net::bandwidth::Consumer>,
    recv: Option<&moq_net::bandwidth::Consumer>,
) -> Sample {
    Sample {
        send_bps: send
            .and_then(|value| value.peek())
            .map(|rate| rate.as_bps()),
        recv_bps: recv
            .and_then(|value| value.peek())
            .map(|rate| rate.as_bps()),
    }
}

// The forwarding cache is untagged. It is attributable only while the first
// session is still serving at the revision where observation began. Once that
// proof is lost, never regain it from a later cache value or a coalesced phase.
struct FirstSessionRecv {
    revision: Option<u64>,
    estimate: Option<moq_net::bandwidth::Consumer>,
}

impl FirstSessionRecv {
    fn new(revision: u64, connects: u64, connected: bool) -> Self {
        Self {
            revision: (connects == 1 && connected).then_some(revision),
            estimate: None,
        }
    }

    fn observe(&mut self, revision: u64, connects: u64, connected: bool) {
        if self.revision != Some(revision) || connects != 1 || !connected {
            self.revision = None;
            self.estimate = None;
        }
    }

    fn sample(
        &mut self,
        wanted: bool,
        subscribe: impl FnOnce() -> moq_net::bandwidth::Consumer,
    ) -> Option<u64> {
        if !wanted || self.revision.is_none() {
            self.estimate = None;
            return None;
        }
        if let Some(estimate) = &self.estimate {
            return estimate.peek().map(|rate| rate.as_bps());
        }
        // Subscribe before reading. The SDK retires the previous forwarding
        // cache asynchronously when the last consumer leaves.
        self.estimate = Some(subscribe());
        None
    }
}

fn outbound_sample(stats: Option<moq_net::session::Stats>, recv_bps: Option<u64>) -> Sample {
    Sample {
        send_bps: stats
            .and_then(|stats| stats.estimated_send_rate)
            .map(|rate| rate.as_bps()),
        recv_bps,
    }
}

fn current_sample(
    sample: Sample,
    sampled_revision: u64,
    current_revision: u64,
    connected: bool,
) -> Sample {
    if connected && sampled_revision == current_revision {
        sample
    } else {
        Sample::default()
    }
}

pub(crate) async fn outbound(
    connection: &Connection,
    observation: Observation,
    peer_id: &str,
    generation: u64,
) -> moq_tokio::Result<()> {
    let observation_id = NEXT_OBSERVATION.fetch_add(1, Ordering::Relaxed);
    let monitor = connection.monitor();
    let mut state = monitor.state();
    let mut recv = FirstSessionRecv::new(
        state.revision,
        state.connects,
        matches!(state.phase, Phase::Connected { .. }),
    );
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    observation.reset(state.connects);
    let mut requested_last_tick = false;
    loop {
        tokio::select! {
            biased;
            result = connection.closed() => return result,
            changed = monitor.state_changed(state.revision) => {
                match changed {
                    Ok(next) => {
                        recv.observe(next.revision, next.connects,
                            matches!(next.phase, Phase::Connected { .. }));
                        state = next;
                        observation.reset(state.connects);
                    }
                    Err(_) => return connection.closed().await,
                }
            }
            _ = tick.tick() => {
                let before = monitor.state();
                recv.observe(before.revision, before.connects,
                    matches!(before.phase, Phase::Connected { .. }));
                // The detail view and sampler both tick once a second. Keep the
                // subscription across one late repaint without adding a timer.
                let requested = observation.take_requested();
                let wanted = requested || requested_last_tick || tracing::enabled!(tracing::Level::DEBUG);
                requested_last_tick = requested;
                let recv_bps = recv.sample(wanted, || connection.recv_bandwidth());
                let sample = if wanted && matches!(before.phase, Phase::Connected { .. }) {
                    outbound_sample(monitor.stats(), recv_bps)
                } else {
                    Sample::default()
                };
                let current = monitor.state();
                recv.observe(current.revision, current.connects,
                    matches!(current.phase, Phase::Connected { .. }));
                // Revision also catches a GOAWAY rollback to the predecessor, which
                // can change the serving session without incrementing connects.
                let sample = current_sample(sample, before.revision, current.revision,
                    matches!(current.phase, Phase::Connected { .. }));
                if current.revision != state.revision {
                    observation.reset(current.connects);
                }
                state = current;
                let epoch = state.connects;
                observation.update(epoch, sample);
                tracing::debug!(stage = "bandwidth", direction = "outbound", observation_id, peer_id,
                    generation, epoch, send_bps = ?sample.send_bps, recv_bps = ?sample.recv_bps,
                    "connection bandwidth estimate");
            }
        }
    }
}

pub(crate) async fn inbound(session: &moq_net::Session, inbound_id: u64) -> moq_net::Error {
    let observation_id = NEXT_OBSERVATION.fetch_add(1, Ordering::Relaxed);
    // An inbound ID is local to this listener; it is not a discovered peer ID.
    let mut estimates = None;
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            reason = session.closed() => return reason,
            _ = tick.tick() => {
                if !tracing::enabled!(tracing::Level::DEBUG) {
                    estimates = None;
                    continue;
                }
                let (send, recv) = estimates.get_or_insert_with(|| (session.send_bandwidth(), session.recv_bandwidth()));
                let sample = read(send.as_ref(), recv.as_ref());
                tracing::debug!(stage = "bandwidth", direction = "inbound", observation_id, inbound_id,
                    send_bps = ?sample.send_bps, recv_bps = ?sample.recv_bps,
                    "unattributed connection bandwidth estimate");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use moq_net::bandwidth::{Producer, Rate};

    #[test]
    fn unavailable_estimates_are_not_zero() {
        assert_eq!(read(None, None), Sample::default());
        assert_eq!(outbound_sample(None, None), Sample::default());
        assert_eq!(
            outbound_sample(Some(Default::default()), None),
            Sample::default()
        );
        let send = Producer::new();
        let recv = Producer::new();
        let send_view = send.consume();
        let recv_view = recv.consume();
        send.set(Some(Rate::ZERO)).unwrap();
        recv.set(Some(Rate::from_bps(456))).unwrap();
        assert_eq!(
            read(Some(&send_view), Some(&recv_view)),
            Sample {
                send_bps: Some(0),
                recv_bps: Some(456),
            }
        );
        recv.set(None).unwrap();
        assert_eq!(read(Some(&send_view), Some(&recv_view)).recv_bps, None);
    }

    #[test]
    fn outbound_only_uses_live_session_send_stats() {
        let mut stats = moq_net::session::Stats::default();
        stats.estimated_send_rate = Some(Rate::from_bps(123));
        assert_eq!(
            outbound_sample(Some(stats), None),
            Sample {
                send_bps: Some(123),
                recv_bps: None,
            }
        );
        stats.estimated_send_rate = Some(Rate::ZERO);
        assert_eq!(outbound_sample(Some(stats), None).send_bps, Some(0));
    }

    #[test]
    fn first_session_receive_demand_and_lifecycle_fence() {
        let source = Producer::new();
        let demand = source.demand();
        let mut recv = FirstSessionRecv::new(10, 1, true);
        assert_eq!(recv.sample(false, || panic!("no demand")), None);
        assert!(!demand.wanted());
        assert_eq!(recv.sample(true, || source.consume()), None);
        assert!(demand.wanted());
        source.set(Some(Rate::ZERO)).unwrap();
        assert_eq!(recv.sample(true, || panic!("already subscribed")), Some(0));
        source.set(Some(Rate::from_bps(456))).unwrap();
        assert_eq!(
            recv.sample(true, || panic!("already subscribed")),
            Some(456)
        );
        assert_eq!(recv.sample(false, || panic!("disabled")), None);
        assert!(!demand.wanted());
        // Forwarding is asynchronous. The opening read cannot establish that
        // a cached value already belongs to the new period of demand.
        assert_eq!(recv.sample(true, || source.consume()), None);
        source.set(Some(Rate::from_bps(789))).unwrap();
        assert_eq!(
            recv.sample(true, || panic!("already subscribed")),
            Some(789)
        );
        recv.observe(11, 1, false); // Migration/close invalidates even without a new connect.
        assert!(!demand.wanted());
        recv.observe(12, 1, true); // A coalesced recovery does not restore provenance.
        assert_eq!(recv.sample(true, || panic!("lost provenance")), None);
        let mut late = FirstSessionRecv::new(20, 2, true);
        assert_eq!(late.sample(true, || panic!("not the first session")), None);
        let mut swapped = FirstSessionRecv::new(10, 1, true);
        swapped.sample(true, || source.consume());
        swapped.observe(11, 2, true);
        assert!(!demand.wanted());
        assert_eq!(swapped.sample(true, || panic!("replacement")), None);
        let mut ended = FirstSessionRecv::new(10, 1, true);
        ended.sample(true, || source.consume());
        drop(ended);
        assert!(!demand.wanted());
    }

    #[test]
    fn lifecycle_change_during_read_discards_the_sample() {
        let old = Sample {
            send_bps: Some(123),
            recv_bps: Some(456),
        };
        assert_eq!(current_sample(old, 10, 10, true), old);
        // Includes handover and rollback with an unchanged connects counter.
        assert_eq!(current_sample(old, 10, 11, true), Sample::default());
        assert_eq!(current_sample(old, 10, 10, false), Sample::default());
    }

    #[test]
    fn reset_and_drop_do_not_contaminate_a_replacement() {
        let observation = Observation::default();
        let old_view = observation.view();
        observation.reset(1);
        observation.update(
            1,
            Sample {
                send_bps: Some(123),
                recv_bps: Some(456),
            },
        );
        observation.reset(2);
        observation.update(
            1,
            Sample {
                send_bps: Some(999),
                recv_bps: Some(999),
            },
        );
        assert_eq!(old_view.sample(), Sample::default());
        let replacement = Observation::default();
        let new_view = replacement.view();
        replacement.reset(1);
        replacement.update(
            1,
            Sample {
                send_bps: Some(789),
                recv_bps: None,
            },
        );
        drop(observation);
        assert_eq!(old_view.sample(), Sample::default());
        assert_eq!(new_view.sample().send_bps, Some(789));
    }
}
