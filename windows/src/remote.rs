//! Remote screen announcement directory over the shared MoQ origin.

use std::collections::BTreeMap;

use moq_tokio::moq_net;
use tokio::{sync::mpsc, task::JoinHandle};

const EVENT_CAPACITY: usize = 32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ScreenAvailability {
    #[default]
    Unavailable,
    Available,
    Withdrawn,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RemoteScreenView {
    pub(crate) revision: u64,
    pub(crate) peer_id: String,
    pub(crate) availability: ScreenAvailability,
}

pub(crate) struct Update {
    pub(crate) path: String,
    pub(crate) view: RemoteScreenView,
}

struct Event {
    path: String,
    peer_id: String,
    broadcast: Option<moq_net::broadcast::Consumer>,
}

pub(crate) struct Directory {
    broadcasts: BTreeMap<String, (moq_net::broadcast::Consumer, u64)>,
    events: mpsc::Receiver<Event>,
    task: JoinHandle<()>,
}

impl Directory {
    pub(crate) fn start(origin: moq_net::origin::Producer, local_peer_id: String) -> Self {
        let (events_tx, events) = mpsc::channel(EVENT_CAPACITY);
        let task = tokio::spawn(async move {
            let mut announcements = origin.consume().announced();
            while let Some(update) = announcements.next().await {
                let (update, active) = match update {
                    moq_net::announce::Event::Start(update)
                    | moq_net::announce::Event::Update(update) => (update, true),
                    moq_net::announce::Event::End(update) => (update, false),
                };
                let path = update.prefix.to_string();
                let Some(peer_id) = announcement_peer(&path, &local_peer_id).map(str::to_owned)
                else {
                    continue;
                };
                let broadcast = if active {
                    match origin
                        .consume()
                        .request_broadcast(path.as_str(), update.route.epoch.clone())
                        .await
                    {
                        Ok(broadcast) => Some(broadcast),
                        Err(error) => {
                            tracing::warn!(%error, "remote screen announcement could not resolve");
                            continue;
                        }
                    }
                } else {
                    None
                };
                if events_tx
                    .send(Event {
                        path,
                        peer_id,
                        broadcast,
                    })
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });
        Self {
            broadcasts: BTreeMap::new(),
            events,
            task,
        }
    }

    pub(crate) async fn recv(&mut self) -> Option<Update> {
        let event = self.events.recv().await?;
        let (availability, revision) = if let Some(broadcast) = event.broadcast {
            let revision = self
                .broadcasts
                .get(&event.path)
                .filter(|(old, _)| {
                    old.is_clone(&broadcast)
                        || (old.info().epoch.is_some()
                            && old.info().epoch == broadcast.info().epoch)
                })
                .map_or_else(
                    moqcast_lan_state::next_announcement_revision,
                    |(_, revision)| *revision,
                );
            self.broadcasts
                .insert(event.path.clone(), (broadcast, revision));
            (ScreenAvailability::Available, revision)
        } else {
            let revision = self
                .broadcasts
                .remove(&event.path)
                .map_or(0, |(_, rev)| rev);
            (ScreenAvailability::Withdrawn, revision)
        };
        Some(Update {
            path: event.path,
            view: RemoteScreenView {
                revision,
                peer_id: event.peer_id,
                availability,
            },
        })
    }

    pub(crate) fn broadcast(&self, path: &str) -> Option<moq_net::broadcast::Consumer> {
        self.broadcasts
            .get(path)
            .map(|(broadcast, _)| broadcast.clone())
    }

    pub(crate) async fn stop(self) -> Result<(), String> {
        self.task.abort();
        let mut errors = crate::cleanup::Errors::default();
        errors.join("remote directory", self.task.await, true);
        errors.finish()
    }
}

fn announcement_peer<'a>(path: &'a str, local_peer_id: &str) -> Option<&'a str> {
    crate::screen_path::peer_id(path).filter(|peer_id| *peer_id != local_peer_id)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{Directory, ScreenAvailability, announcement_peer};

    #[test]
    fn directory_accepts_only_canonical_remote_screen_paths() {
        assert_eq!(
            announcement_peer("moqcast.screen/peer", "local"),
            Some("peer")
        );
        assert_eq!(announcement_peer("moqcast.screen/local", "local"), None);
        assert_eq!(
            announcement_peer("moqcast.screen/peer/extra", "local"),
            None
        );
        assert_eq!(announcement_peer("other/peer", "local"), None);
    }

    #[tokio::test]
    async fn announced_broadcast_resolves_withdraws_and_restarts() {
        let origin = moq_tokio::origin::spawn();
        let mut directory = Directory::start(origin.clone(), "local".to_owned());
        let broadcast = origin
            .create_broadcast("moqcast.screen/remote")
            .expect("broadcast");
        broadcast
            .announce(moq_tokio::moq_net::origin::Route::default())
            .expect("announcement");

        let available = tokio::time::timeout(Duration::from_secs(3), directory.recv())
            .await
            .expect("announcement bounded")
            .expect("available");
        assert_eq!(available.view.availability, ScreenAvailability::Available);
        let first_revision = available.view.revision;
        let previous = directory
            .broadcast(&available.path)
            .expect("first broadcast");

        broadcast.close();
        let withdrawn = tokio::time::timeout(Duration::from_secs(3), directory.recv())
            .await
            .expect("retraction bounded")
            .expect("withdrawn");
        assert_eq!(withdrawn.view.availability, ScreenAvailability::Withdrawn);
        assert!(directory.broadcast(&withdrawn.path).is_none());

        let restarted = origin.create_broadcast(&available.path).expect("restart");
        restarted
            .announce(moq_tokio::moq_net::origin::Route::default())
            .expect("new announcement");
        let available = tokio::time::timeout(Duration::from_secs(3), directory.recv())
            .await
            .expect("restart bounded")
            .expect("available again");
        assert_eq!(available.view.availability, ScreenAvailability::Available);
        assert_ne!(first_revision, available.view.revision);
        let current = directory.broadcast(&available.path).expect("new broadcast");
        assert!(!current.is_closed());
        assert!(!current.is_clone(&previous));
        restarted.close();
        directory.stop().await.unwrap();
    }
}
