//! Relay state shared by the Windows and Linux supervisors.
include!("lifecycle.rs");
include!("transport.rs");
mod bitrate;
mod nearby_allocators;

#[allow(unused_imports)]
pub(crate) use bitrate::{AudioBandwidth, PublishBandwidth, drive_bridge};
#[allow(unused_imports)]
pub(crate) use nearby_allocators::{AllocatorGuard, NearbyAllocators, NearbyPeers};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum MediaRoute {
    #[default]
    Nearby,
    Watching(Selection, u64),
    Publishing {
        connection: Generation,
        path: String,
    },
}

impl MediaRoute {
    pub(crate) fn is_relay(&self) -> bool {
        !matches!(self, Self::Nearby)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Connect(Config),
    Disconnect(Generation),
    Watch(Selection),
    Stop(MediaRoute),
}

#[derive(Default)]
pub(crate) struct Link {
    owner: Option<Owner>,
    request: Option<Request>,
}

pub(crate) enum Update {
    Directory,
    Broadcast(Result<moq_net::broadcast::Consumer, String>),
    Closed(String),
}

impl Link {
    pub(crate) fn connect(&mut self, state: &mut Snapshot, config: Config) {
        if self.owner.is_some() {
            return;
        }
        state.server = config.summary();
        state.error = None;
        state.entries.clear();
        state.lifecycle.begin(Phase::Connecting);
        match Owner::start(config) {
            Ok(owner) => self.owner = Some(owner),
            Err(error) => {
                state.lifecycle.begin(Phase::Failed);
                state.error = Some(error);
            }
        }
    }

    pub(crate) fn monitor(&self) -> Option<moq_tokio::connection::Monitor> {
        self.owner.as_ref().and_then(Owner::monitor)
    }

    pub(crate) fn publish_target(
        &self,
        state: &mut Snapshot,
        connection: Generation,
        path: &str,
    ) -> Option<PublishTarget> {
        if state.lifecycle.phase() != Phase::Connected || state.lifecycle.generation() != connection
        {
            return None;
        }
        self.owner.as_ref()?.start_publish(state, path)
    }

    pub(crate) fn request(&mut self, state: &Snapshot, selection: &Selection) -> bool {
        if !state.contains(selection) || self.request.is_some() {
            return false;
        }
        self.request = self.owner.as_ref().and_then(|o| o.request(selection));
        self.request.is_some()
    }

    pub(crate) fn cancel_request(&mut self) {
        self.request = None;
    }

    pub(crate) async fn next(&mut self, state: &mut Snapshot) -> Update {
        let Some(owner) = &mut self.owner else {
            return std::future::pending().await;
        };
        tokio::select! {
            event = owner.recv() => match event {
                Event::Connected => {
                    let generation = state.lifecycle.generation();
                    state.lifecycle.apply(generation, Phase::Connected);
                    tracing::info!(relay_generation = generation.value(), "manual relay connected");
                    state.version = owner.version();
                    Update::Directory
                }
                Event::Announcement(event) => {
                    owner.apply(state, event);
                    Update::Directory
                }
                Event::Closed(error) => Update::Closed(error),
            },
            result = async { self.request.as_mut().unwrap().await }, if self.request.is_some() => {
                self.request = None;
                Update::Broadcast(result.map_err(|_| "The selected Relay broadcast is no longer available.".to_owned()))
            }
        }
    }

    pub(crate) async fn close(&mut self, state: &mut Snapshot, error: Option<String>) {
        self.cancel_request();
        let Some(owner) = self.owner.take() else {
            return;
        };
        state.lifecycle.begin(Phase::Disconnecting);
        let closed = owner.close().await;
        state.error = match (error, closed) {
            (Some(reason), Err(cleanup)) => Some(format!("{reason}; {cleanup}")),
            (reason, Ok(())) => reason,
            (None, Err(cleanup)) => Some(cleanup),
        };
        state.entries.clear();
        state.version = None;
        state.lifecycle.begin(if state.error.is_some() {
            Phase::Failed
        } else {
            Phase::Disconnected
        });
    }
}

#[cfg(test)]
mod link_tests {
    use super::*;
    use std::{
        future::Future,
        task::{Context, Waker},
        time::Duration,
    };

    #[tokio::test]
    async fn cancelled_waits_disconnect_and_reconnect_keep_connection_ownership() {
        tokio::time::timeout(Duration::from_secs(10), async {
            let (addr, pin, server) = test_server::listen().await;
            let config = Config::parse(&format!("moqt://{addr}/"), &pin).unwrap();
            let mut state = Snapshot::default();
            let mut link = Link::default();
            link.connect(&mut state, config.clone());
            {
                // The caller can select a command while waiting on the initial handshake.
                let mut wait = std::pin::pin!(link.next(&mut state));
                assert!(
                    wait.as_mut()
                        .poll(&mut Context::from_waker(Waker::noop()))
                        .is_pending()
                );
            }
            assert_eq!(state.lifecycle.phase(), Phase::Connecting);
            link.close(&mut state, None).await;
            assert_eq!(state.lifecycle.phase(), Phase::Disconnected);

            let mut publisher = Owner::start(config.clone()).unwrap();
            assert!(matches!(publisher.recv().await, Event::Connected));
            let path = "test/reconnect";
            let origin = publisher.publish_target(path).unwrap().origin;
            let claim = origin.route(path, Default::default()).unwrap();
            let mut previous = None;
            for _ in 0..2 {
                link.connect(&mut state, config.clone());
                let generation = state.lifecycle.generation();
                assert!(matches!(link.next(&mut state).await, Update::Directory));
                assert_eq!(state.lifecycle.phase(), Phase::Connected);
                assert!(
                    link.publish_target(&mut state, generation, "test/local")
                        .is_some()
                );
                while !state.entries.contains_key(path) {
                    assert!(matches!(link.next(&mut state).await, Update::Directory));
                }
                let current = Selection {
                    generation,
                    path: path.into(),
                    revision: state.entries[path],
                };
                if let Some(old) = &previous {
                    assert!(!link.request(&state, old));
                    assert_ne!(old.generation, current.generation);
                    assert_eq!(old.revision, current.revision);
                    assert!(
                        link.publish_target(&mut state, old.generation, "test/local")
                            .is_none()
                    );
                }
                assert!(link.request(&state, &current));
                assert!(!link.request(&state, &current));
                link.cancel_request();
                assert!(link.request(&state, &current));
                let Update::Broadcast(Ok(received)) = link.next(&mut state).await else {
                    panic!("expected a broadcast for the active request");
                };
                assert_eq!(received.info().identity.as_ref(), Some(&claim.identity()));
                drop(received);
                assert!(link.request(&state, &current));
                link.close(&mut state, None).await;
                assert!(link.request.is_none());
                assert!(state.entries.is_empty());
                assert!(state.version.is_none());
                assert_eq!(state.lifecycle.phase(), Phase::Disconnected);
                previous = Some(current);
            }
            drop((claim, origin));
            publisher.close().await.unwrap();
            server.abort();
        })
        .await
        .expect("bounded manual connection lifecycle");
    }

    #[tokio::test]
    async fn peer_disconnect_needs_an_explicit_new_connect() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (addr, pin, server) = test_server::listen().await;
            let config = Config::parse(&format!("https://{addr}/"), &pin).unwrap();
            let mut state = Snapshot::default();
            let mut link = Link::default();
            link.connect(&mut state, config);
            assert!(matches!(link.next(&mut state).await, Update::Directory));
            server.close_connections();
            let Update::Closed(error) = link.next(&mut state).await else {
                panic!("manual relay attempted transparent recovery");
            };
            link.close(&mut state, Some(error)).await;
            assert_eq!(state.lifecycle.phase(), Phase::Failed);
            assert!(state.error.is_some());
            assert!(link.owner.is_none());
            assert!(state.version.is_none());
            server.abort();
        })
        .await
        .expect("bounded peer disconnect");
    }
}

#[path = "remember.rs"]
pub(crate) mod remember;

#[path = "controls.rs"]
pub(crate) mod controls;

#[cfg(test)]
#[path = "test_server.rs"]
pub(crate) mod test_server;
