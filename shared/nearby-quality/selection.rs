//! Local UI choices for one Nearby screen. A route can offer a choice, but
//! only an explicit click consumes it and requests the video subscription.
use super::{LowerPicture, Scheduled};
use crate::nearby_quality::{link::choice::Choice, lower_size, playback::Display};
use crate::nearby_timing::Clock;
use moq_net::{broadcast, origin};
use moq_video::{Size, decode};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use tokio::{
    runtime::Handle,
    sync::watch,
    time::{Duration, Instant},
};

fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

enum Action {
    Offered(u64),
    Requested(u64),
    Cancelling,
}

struct Ticket {
    action: Mutex<Action>,
    media: origin::Consumer,
    screen: broadcast::Consumer,
    choice: Choice,
}

type Available = Option<Arc<Ticket>>;

/// Owned by the original playback task. Retaining its last frame never
/// extends discovery or a pending read beyond this watch.
pub(crate) struct Menu {
    offers: watch::Receiver<Available>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Menu {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Menu {
    pub(crate) fn observe(
        media: Option<&origin::Consumer>,
        screen: &broadcast::Consumer,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Option<Self> {
        let media = media?.clone();
        if !media.allowed().overlaps("moqcast.view") || !media.allowed().overlaps("moqcast.lower") {
            return None;
        }
        let screen = screen.clone();
        let (tx, offers) = watch::channel(None);
        let task = tokio::spawn(async move {
            tokio::select! {
                () = screen.closed() => {}
                () = observe(&media, &screen, &tx, &wake) => {}
            }
            drop(tx);
            wake();
        });
        Some(Self { offers, task })
    }

    pub(crate) fn frame(&self, clock: Clock, original: Size) -> Option<Source> {
        lower_size((original.width, original.height))?;
        Some(Source {
            offers: self.offers.clone(),
            runtime: Handle::current(),
            clock,
            original,
        })
    }
}

async fn observe(
    media: &origin::Consumer,
    screen: &broadcast::Consumer,
    tx: &watch::Sender<Available>,
    wake: &(impl Fn() + Sync),
) {
    let Some(identity) = screen.info().identity.as_ref() else {
        return;
    };
    let path = screen.info().path.as_str();
    // Resolve the original first. peer_node is assigned locally by the
    // session, unlike the sender-supplied path and broadcast identity.
    let Ok(prefix) = moq_net::Prefix::try_from(path) else {
        return;
    };
    let Ok(original) = media.scope("", &[prefix].into_iter().collect()) else {
        return;
    };
    let mut events = original.routes();
    let peer = loop {
        let Some(event) = events.next().await else {
            return;
        };
        if event.announce.prefix.as_str() == path {
            let route = &event.announce.route;
            if route.identity() != identity
                || !route.available()
                || !matches!(event.kind, origin::RouteKind::Start)
            {
                return;
            }
            let Some(peer) = route.peer_node() else {
                return;
            };
            break peer;
        }
    };

    // The same broadcast identity can be advertised on two direct links.
    // Verify that the directory still serves the player's original handle.
    let Ok(current) = media.request(path, identity.clone()).await else {
        return;
    };
    if !screen.is_clone(&current) {
        return;
    }
    drop(current);

    // Start a fresh cursor so an offer announced before the screen is
    // eligible too. Retain at most one ticket, never a list supplied by peers.
    let prefix = moq_net::Prefix::try_from("moqcast.view").expect("static choice prefix");
    let Ok(options) = media.scope("", &[prefix].into_iter().collect()) else {
        return;
    };
    let mut routes = options.routes();
    let mut active = None;
    loop {
        let event = tokio::select! {
            biased;
            event = events.next() => {
                let Some(event) = event else { break };
                if event.announce.prefix.as_str() != path {
                    continue;
                }
                let route = &event.announce.route;
                if !matches!(event.kind, origin::RouteKind::Update) || !route.available()
                    || route.identity() != identity || route.peer_node() != Some(peer) {
                    break;
                }
                continue;
            }
            event = routes.next() => {
                let Some(event) = event else { break };
                event
            }
        };
        let route = &event.announce.route;
        let prefix = &event.announce.prefix;
        let live = route.peer_node() == Some(peer)
            && route.available()
            && matches!(
                event.kind,
                origin::RouteKind::Start | origin::RouteKind::Update | origin::RouteKind::Restart
            );
        if live && let Some(choice) = Choice::announced(screen, &event) {
            active = Some((prefix.clone(), route.identity().clone()));
            tx.send_replace(Some(Arc::new(Ticket {
                action: Mutex::new(Action::Offered(next_id())),
                media: media.clone(),
                screen: screen.clone(),
                choice,
            })));
            wake();
        } else if let Some((old_path, old_id)) = &active
            && old_path == prefix
            && (!live || old_id != route.identity())
        {
            active = None;
            tx.send_replace(None);
            wake();
        }
    }
}

#[derive(Clone)]
pub(crate) struct Source {
    offers: watch::Receiver<Available>,
    runtime: Handle,
    clock: Clock,
    original: Size,
}

impl Source {
    pub(crate) fn available(&self) -> Option<u64> {
        if self.offers.has_changed().is_err() || !self.clock.is_open() {
            return None;
        }
        let current = self.offers.borrow();
        let ticket = current.as_ref()?;
        match *ticket.action.lock().unwrap() {
            Action::Offered(id) => Some(id),
            _ => None,
        }
    }

    pub(crate) fn cancel(&self, id: u64) {
        let current = self.offers.borrow();
        if let Some(ticket) = current.as_ref() {
            let mut action = ticket.action.lock().unwrap();
            if matches!(*action, Action::Requested(active) if id == active) {
                *action = Action::Cancelling;
            }
        }
    }

    pub(crate) fn select<F: LowerPicture + Send + Sync + 'static, R>(
        &self,
        id: u64,
        view: u64,
        display: &mut Display<F, R>,
        wake: impl Fn() + Clone + Send + Sync + 'static,
    ) {
        let mut offers = self.offers.clone();
        let Some(ticket) = offers.borrow_and_update().clone() else {
            return;
        };
        if !matches!(offers.has_changed(), Ok(false)) || !self.clock.is_open() {
            return;
        }
        let mut action = ticket.action.lock().unwrap();
        if !matches!(*action, Action::Offered(current) if current == id) {
            return;
        }
        let Some(reader) = display.prepare(view, id, wake.clone()) else {
            return;
        };
        *action = Action::Requested(id);
        drop(action);
        let clock = self.clock.clone();
        let size = self.original;
        self.runtime.spawn(async move {
            let read = async {
                let deadline = Instant::now() + Duration::from_secs(3);
                let prepared = tokio::select! {
                    biased;
                    () = reader.retired() => {
                        // No request was sent. After that boundary only a new
                        // announcement can make the button available again.
                        let mut action = ticket.action.lock().unwrap();
                        if matches!(*action, Action::Cancelling) {
                            *action = Action::Offered(next_id());
                            drop(action);
                            wake();
                        }
                        return Ok(());
                    }
                    result = ticket.choice.prepare(&ticket.media, &ticket.screen, deadline) => result?,
                };
                let Some(viewing) = prepared.request(reader.retired()).await? else {
                    return Ok(());
                };
                Scheduled::new(reader, clock.clone())
                    .watch(viewing, size, &decode::Config::new())
                    .await
            };
            tokio::select! {
                biased;
                () = clock.closed() => {}
                _ = offers.changed() => {}
                result = read => {
                    if let Err(error) = result {
                        tracing::debug!(%error, "Nearby alternate video unavailable");
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nearby_quality::{
        LowerGate, LowerOutput, PayloadReaders,
        link::{Output, tests::connect},
    };
    use crate::nearby_timing::Timeline;
    use tokio::sync::Notify;

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn the_same_screen_on_two_connections_only_offers_the_matching_read() {
        moq_tokio::crypto::install_default();
        tokio::time::timeout(Duration::from_secs(6), async {
            let origin = moq_tokio::origin::spawn();
            let path = "moqcast.screen/desktop";
            let screen = origin.route(path, origin::RouteOptions::hidden()).unwrap();
            screen.announce().unwrap();
            let (_route, lower, _video) =
                LowerOutput::open(&origin, screen.broadcast(), Default::default()).unwrap();
            let (tx, readers) = watch::channel(PayloadReaders::default());
            let output = Output::new(
                lower,
                LowerGate::new((1920, 1080)).unwrap().offer(),
                Arc::new(tx),
            );
            let (_first, a) = connect(&origin, &screen, true).await;
            let (mut second, b) = connect(&origin, &screen, false).await;
            let first_screen = a.resolve(path, screen.identity()).await;
            let second_screen = b.resolve(path, screen.identity()).await;
            let media = b.media.consume();
            let clock = Timeline::default();
            let check = async {
                // First prove the offer exists, then try the same path and
                // identity with a player bound to a different connection.
                for (current, visible) in [(&second_screen, true), (&first_screen, false)] {
                    let changed = Arc::new(Notify::new());
                    let signal = changed.clone();
                    let menu =
                        Menu::observe(Some(&media), current, move || signal.notify_one()).unwrap();
                    let source = menu.frame(clock.clock(), Size::new(1920, 1080)).unwrap();
                    changed.notified().await;
                    assert_eq!(source.available().is_some(), visible);
                    assert!(!readers.has_changed().unwrap());
                }
            };
            tokio::select! {
                result = second.serve_choice(&output, Instant::now()+Duration::from_secs(4)) => {
                    panic!("unexpected end of offer: {result:?}");
                }
                () = check => {}
            }
        })
        .await
        .expect("missing route or unresolved choice");
    }
}
