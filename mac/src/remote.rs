//! Remote screen announcements received through the direct-session origin.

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
pub(crate) struct ScreenView {
    pub(crate) revision: u64,
    pub(crate) peer_id: String,
    pub(crate) availability: ScreenAvailability,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Update {
    pub(crate) replaced: bool,
    pub(crate) path: String,
    pub(crate) view: ScreenView,
}

struct Event {
    epoch: Option<moq_net::Epoch>,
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
                        epoch: update.route.epoch,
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
        loop {
            let event = self.events.recv().await?;
            if let Some(update) = self.apply(event) {
                return Some(update);
            }
        }
    }

    fn apply(&mut self, event: Event) -> Option<Update> {
        let previous = self.broadcasts.get(&event.path);
        let same_epoch = previous.is_some_and(|(old, _)| old.info().epoch == event.epoch);
        let (availability, replaced, revision) = if let Some(broadcast) = event.broadcast {
            let replaced = previous.is_some() && !same_epoch;
            let revision = previous
                .filter(|(old, _)| {
                    old.is_clone(&broadcast) || (event.epoch.is_some() && same_epoch)
                })
                .map_or_else(
                    moqcast_lan_state::next_announcement_revision,
                    |(_, revision)| *revision,
                );
            self.broadcasts
                .insert(event.path.clone(), (broadcast, revision));
            (ScreenAvailability::Available, replaced, revision)
        } else {
            // A late withdrawal from A cannot remove a newer B at the same path.
            if !same_epoch {
                return None;
            }
            let (_, revision) = self.broadcasts.remove(&event.path)?;
            (ScreenAvailability::Withdrawn, false, revision)
        };
        Some(Update {
            replaced,
            path: event.path,
            view: ScreenView {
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
    crate::contract::screen_peer_id(path).filter(|peer_id| *peer_id != local_peer_id)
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
    async fn replacing_the_same_path_ignores_the_old_epoch_withdrawal() {
        use super::Event;
        use moq_tokio::moq_net as net;

        let mut directory = Directory::start(moq_tokio::origin::spawn(), "local".into());
        let path = "moqcast.screen/peer";
        let first = net::Epoch::mint();
        let second = net::Epoch::mint();
        let producer = |epoch: &net::Epoch| {
            let mut info = net::broadcast::Info::default();
            info.epoch = Some(epoch.clone());
            info.produce()
        };
        let announcement =
            |epoch: &net::Epoch, broadcast: Option<&net::broadcast::Producer>| Event {
                epoch: Some(epoch.clone()),
                path: path.into(),
                peer_id: "peer".into(),
                broadcast: broadcast.map(net::broadcast::Producer::consume),
            };
        let a = producer(&first);
        let b = producer(&second);
        assert!(
            !directory
                .apply(announcement(&first, Some(&a)))
                .unwrap()
                .replaced
        );
        assert!(
            directory
                .apply(announcement(&second, Some(&b)))
                .unwrap()
                .replaced
        );
        assert!(directory.apply(announcement(&first, None)).is_none());
        assert_eq!(
            directory.broadcast(path).unwrap().info().epoch.as_ref(),
            Some(&second)
        );
        assert_eq!(
            directory
                .apply(announcement(&second, None))
                .unwrap()
                .view
                .availability,
            ScreenAvailability::Withdrawn
        );
        directory.stop().await.unwrap();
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
            .expect("withdrawal bounded")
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
