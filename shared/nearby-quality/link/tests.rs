use super::super::{LowerAction, LowerGate, LowerOutput};
use super::*;
use moq_net::{Timestamp, broadcast, frame, track};
use std::{net::SocketAddr, time::Duration};

const MAIN: &str = "moqcast.screen/desktop";
const PATH: &str = "/.cluster/test";

fn config(fingerprint: String) -> connect::Config {
    let mut config = connect::Config::default();
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.tls.fingerprint = vec![fingerprint];
    config.goaway.redirect = moq_tokio::Redirect::Ignore;
    config.version = config
        .versions()
        .iter()
        .filter(|v| v.has_request_path())
        .copied()
        .collect();
    config
}

pub(crate) struct Viewer {
    _listener: moq_tokio::Listener,
    pub(crate) media: origin::Producer,
    transport: Transport,
}

impl Viewer {
    fn abort(&self) {
        match &self.transport {
            Transport::Inbound(session) => session.abort(SessionError::Cancel.into()),
            Transport::Outbound(connection) => connection.abort(SessionError::Cancel.into()),
        }
    }

    pub(crate) async fn resolve(&self, path: &str, id: Identity) -> broadcast::Consumer {
        let consumer = self.media.consume();
        let mut routes = consumer.routes();
        loop {
            let change = routes.next().await.unwrap();
            if change.announce.prefix.as_str() == path && change.announce.route.identity() == &id {
                break;
            }
        }
        consumer.request(path, id).await.unwrap()
    }

    pub(crate) async fn watch(&self, path: &str, id: Identity, name: &str) -> track::Subscriber {
        self.resolve(path, id)
            .await
            .track(name)
            .unwrap()
            .subscribe(track::Subscription::default())
            .await
            .unwrap()
    }
}

pub(crate) async fn connect<'a>(
    source: &'a origin::Producer,
    screen: &'a origin::Route,
    outgoing: bool,
) -> (Link<'a>, Viewer) {
    let bind: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let mut settings = moq_tokio::listen::Config::default();
    settings.bind = Some(moq_tokio::listen::Bind::Addr(bind));
    settings.tls.generate = vec!["localhost".into()];
    let server = settings.init(moq_tokio::quic::Config::default()).unwrap();
    let addr = server.local_addr().unwrap();
    let config = config(
        server
            .certificates()
            .fingerprints()
            .into_iter()
            .next()
            .unwrap(),
    );
    let mut listener = server.listen().await.unwrap();
    let media = crate::nearby_ingress::with_choices(&moq_tokio::origin::spawn()).unwrap();
    let share = Publication::new(source, screen).unwrap();
    let url = format!("moqt://{addr}{PATH}").parse().unwrap();
    if outgoing {
        let blocked = std::net::UdpSocket::bind(bind).unwrap();
        let pinned = connect::Addr::pinned(url, [blocked.local_addr().unwrap(), addr]).unwrap();
        let dial = share.dial(
            config,
            Addrs::new(pinned),
            PATH,
            Instant::now() + Duration::from_secs(4),
        );
        let accept = async {
            let request = listener.accept().await.unwrap();
            assert_eq!(request.path(), PATH);
            request.with_subscriber(media.clone()).ok().await.unwrap()
        };
        let (local, remote) = tokio::join!(dial, accept);
        (
            local.unwrap(),
            Viewer {
                _listener: listener,
                media,
                transport: Transport::Inbound(remote),
            },
        )
    } else {
        let dial = config
            .init(Default::default())
            .unwrap()
            .with_reconnect(false)
            .with_subscriber(media.clone())
            .connect(url);
        let request = listener.accept().await.unwrap();
        let (local, remote) = tokio::join!(share.accept(request, |p| p == PATH), dial);
        (
            local.unwrap(),
            Viewer {
                _listener: listener,
                media,
                transport: Transport::Outbound(remote.unwrap()),
            },
        )
    }
}

fn selection(link: &Link<'_>, lower: &LowerTrack) -> Selection {
    Selection {
        link: link.id().clone(),
        screen: link.screen.identity(),
        generation: 1,
        lower: lower.identity.clone(),
        name: lower.name.clone(),
    }
}

fn prepare(screen: &broadcast::Producer, name: &str) -> track::Producer {
    screen
        .reserve_unlisted_track(name)
        .unwrap()
        .accept(track::Info::default())
}

async fn receive(reader: &mut track::Subscriber, marker: u8) {
    let mut group = reader.recv_group().await.unwrap().unwrap();
    assert_eq!(
        group.read_frame().await.unwrap().unwrap().payload.as_ref(),
        &[marker]
    );
}

fn send(track: &mut track::Producer, marker: u8) {
    track
        .append_group(frame::Frame::new(
            Timestamp::unscaled(marker.into()),
            vec![marker],
        ))
        .unwrap()
        .finish()
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn direct_links_isolate_reentry_and_release_the_last_reader_on_a_static_screen() {
    moq_tokio::crypto::install_default();
    tokio::time::timeout(Duration::from_secs(10), async {
        let origin = moq_tokio::origin::spawn();
        let screen = origin.route(MAIN, origin::RouteOptions::hidden()).unwrap();
        let mut audio = prepare(screen.broadcast(), "original.opus");
        screen.announce().unwrap();
        let (first_output, lower, mut video) =
            LowerOutput::open(&origin, screen.broadcast(), Default::default()).unwrap();
        let mut gate = LowerGate::new((1920, 1080)).unwrap();
        let offer = gate.offer();
        let (tx, readers) = watch::channel(PayloadReaders::default());
        let output = Output::new(lower.clone(), offer.clone(), Arc::new(tx));
        let path = lower.broadcast.info().path.as_str();
        let (mut first, a) = connect(&origin, &screen, false).await;
        let (mut second, b) = connect(&origin, &screen, true).await;
        let mut original = a.watch(MAIN, screen.identity(), "original.opus").await;
        let select = selection(&first, &lower);
        assert!(second.begin(&select, &output).is_err());
        let one = first.begin(&select, &output).unwrap();
        let mut left = a.watch(path, lower.identity.clone(), &lower.name).await;
        // subscribe() can return from cached track info before the publisher
        // sees the subscription. Check each link after it receives the still.
        send(&mut video, 7);
        receive(&mut left, 7).await;
        assert!(
            b.media
                .consume()
                .request(path, lower.identity.clone())
                .await
                .is_err()
        );
        assert_eq!(
            gate.update(Some(&offer), Some(&readers.borrow())),
            LowerAction::Wait
        );
        assert!(first.subscribed(&one, &output));
        assert!(!first.subscribed(&one, &output));
        assert_eq!(
            gate.update(Some(&offer), Some(&readers.borrow())),
            LowerAction::Start
        );
        let two = second.begin(&selection(&second, &lower), &output).unwrap();
        // The first reader is live. Neither that demand nor the second
        // link's metadata request proves a video read on the second link.
        let remote = b.resolve(path, lower.identity.clone()).await;
        let metadata = remote
            .meta(&lower.name)
            .unwrap()
            .subscribe(track::Subscription::default())
            .await
            .unwrap();
        assert!(!second.subscribed(&two, &output));
        drop(metadata);
        let mut right = b.watch(path, lower.identity.clone(), &lower.name).await;
        receive(&mut right, 7).await;
        assert!(!second.subscribed(&one, &output));
        assert!(second.subscribed(&two, &output));
        assert_eq!(readers.borrow().count, 2);
        assert!(first.end(&one));
        assert!(left.recv_group().await.is_err());
        assert!(first.begin(&select, &output).is_err());
        assert!(!first.subscribed(&one, &output));
        assert_eq!(
            gate.update(Some(&offer), Some(&readers.borrow())),
            LowerAction::Keep
        );
        send(&mut audio, 9);
        receive(&mut original, 9).await;
        b.abort();
        second.ended().await;
        assert_eq!(
            gate.update(Some(&offer), Some(&readers.borrow())),
            LowerAction::Retire
        );
        drop(first_output);
        let (_next_output, next, mut still) =
            LowerOutput::open(&origin, screen.broadcast(), Default::default()).unwrap();
        assert_ne!(lower.identity, next.identity);
        let mut gate = LowerGate::new((1920, 1080)).unwrap();
        let offer = gate.offer();
        let (tx, readers) = watch::channel(PayloadReaders::default());
        let output = Output::new(next.clone(), offer.clone(), Arc::new(tx));
        let (mut replacement, c) = connect(&origin, &screen, true).await;
        assert!(
            replacement
                .begin(&selection(&second, &lower), &output)
                .is_err()
        );
        assert!(!replacement.end(&two));
        assert!(
            replacement
                .begin(&selection(&replacement, &lower), &output)
                .is_err()
        );
        let lower = next;
        let path = lower.broadcast.info().path.as_str();
        let third = replacement
            .begin(&selection(&replacement, &lower), &output)
            .unwrap();
        let mut last = c.watch(path, lower.identity.clone(), &lower.name).await;
        send(&mut still, 8);
        receive(&mut last, 8).await;
        assert!(replacement.subscribed(&third, &output));
        assert_eq!(
            gate.update(Some(&offer), Some(&readers.borrow())),
            LowerAction::Start
        );
        screen.withdraw();
        replacement.ended().await;
        assert!(!replacement.end(&third));
        assert_eq!(
            gate.update(Some(&offer), Some(&readers.borrow())),
            LowerAction::Retire
        );
        assert!(last.recv_group().await.is_err());
        assert!(
            replacement
                .begin(&selection(&replacement, &lower), &output)
                .is_err()
        );
        c.abort();
        a.abort();
    })
    .await
    .expect("direct Nearby session stalled");
}

#[test]
fn a_pending_receipt_does_not_keep_a_cancelled_output_connected() {
    let (origin, _driver) = origin::Producer::new(Default::default());
    let screen = origin.route(MAIN, origin::RouteOptions::hidden()).unwrap();
    screen.announce().unwrap();
    let (_route, lower, _track) =
        LowerOutput::open(&origin, screen.broadcast(), Default::default()).unwrap();
    let offer = LowerGate::new((1920, 1080)).unwrap().offer();
    let (tx, readers) = watch::channel(PayloadReaders::default());
    let output = Output::new(lower.clone(), offer, Arc::new(tx));
    let pending = output.join(&lower).unwrap();
    drop(output);
    assert!(readers.has_changed().is_err());
    drop(pending);
}

pub(crate) async fn next_choice(
    routes: &mut origin::Routes,
    screen: &broadcast::Consumer,
) -> choice::Choice {
    while let Some(event) = routes.next().await {
        if let Some(offer) = choice::Choice::announced(screen, &event) {
            return offer;
        }
    }
    panic!("viewer disconnected")
}

impl Viewer {
    pub(crate) async fn choose(&self, screen: &broadcast::Consumer) -> choice::Viewing {
        let media = self.media.consume();
        next_choice(&mut media.routes(), screen)
            .await
            .watch(&media, screen, Instant::now() + Duration::from_secs(3))
            .await
            .unwrap()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn choices_follow_the_viewer_over_quic_even_without_new_frames() {
    moq_tokio::crypto::install_default();
    tokio::time::timeout(Duration::from_secs(8), async {
        for outgoing in [false, true] {
            let origin = moq_tokio::origin::spawn();
            let screen = origin.route(MAIN, origin::RouteOptions::hidden()).unwrap();
            let mut audio = prepare(screen.broadcast(), "original.opus");
            let mut main = prepare(screen.broadcast(), "main.avc3");
            screen.announce().unwrap();
            let (_route, lower, mut video) =
                LowerOutput::open(&origin, screen.broadcast(), Default::default()).unwrap();
            let (tx, readers) = watch::channel(PayloadReaders::default());
            let output = Output::new(
                lower,
                LowerGate::new((1920, 1080)).unwrap().offer(),
                Arc::new(tx),
            );
            let (mut owner, viewer) = connect(&origin, &screen, outgoing).await;
            let current = viewer.resolve(MAIN, screen.identity()).await;
            let mut sound = viewer.watch(MAIN, screen.identity(), "original.opus").await;
            let mut original = viewer.watch(MAIN, screen.identity(), "main.avc3").await;
            let select = async {
                let viewing = viewer.choose(&current).await;
                assert_eq!(readers.borrow().count, 1);
                send(&mut video, 1);
                let failed = viewing
                    .receive(std::future::pending(), async |mut track| {
                        receive(&mut track, 1).await;
                        anyhow::bail!("local presentation failed")
                    })
                    .await;
                assert!(failed.is_err());
            };
            let (result, ()) = tokio::join!(
                owner.serve_choice(&output, Instant::now() + Duration::from_secs(3)),
                select
            );
            result.unwrap();
            assert_eq!(readers.borrow().count, 0);
            send(&mut audio, 2);
            send(&mut main, 3);
            receive(&mut sound, 2).await;
            receive(&mut original, 3).await;
        }
    })
    .await
    .expect("Nearby choice stalled");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn revocation_reentry_and_lower_failure_leave_the_same_original_subscriptions_alive() {
    moq_tokio::crypto::install_default();
    tokio::time::timeout(Duration::from_secs(8), async {
        let origin = moq_tokio::origin::spawn();
        let screen = origin.route(MAIN, origin::RouteOptions::hidden()).unwrap();
        let mut audio = prepare(screen.broadcast(), "original.opus");
        let mut main = prepare(screen.broadcast(), "main.avc3");
        screen.announce().unwrap();
        let (route, lower, _video) =
            LowerOutput::open(&origin, screen.broadcast(), Default::default()).unwrap();
        let (tx, readers) = watch::channel(PayloadReaders::default());
        let output = Output::new(lower, LowerGate::new((1920, 1080)).unwrap().offer(), Arc::new(tx));
        let (mut link, peer) = connect(&origin, &screen, true).await;
        let media = peer.media.consume();
        let current = peer.resolve(MAIN, screen.identity()).await;
        let mut routes = media.routes();
        let mut sound = peer.watch(MAIN, screen.identity(), "original.opus").await;
        let mut high = peer.watch(MAIN, screen.identity(), "main.avc3").await;
        let deadline = Instant::now() + Duration::from_secs(4);
        let select = async {
            let choice = next_choice(&mut routes, &current).await;
            choice.watch(&media, &current, deadline).await.unwrap()
        };
        // Cancel the publisher task with the viewer still holding all tracks.
        let mut first = tokio::select! {
            result = link.serve_choice(&output, deadline) => panic!("premature release: {result:?}"),
            active = select => active,
        };
        assert_eq!(readers.borrow().count, 0);
        assert!(first.video().recv_group().await.is_err());
        // A resolved route or a local subscriber can outlive revocation.
        // It must terminate without delivering another group.
        let path = output.lower.broadcast.info().path.as_str();
        let auth = match &peer.transport {
            Transport::Inbound(session) => session.auth(),
            Transport::Outbound(connection) => connection.auth(),
        };
        let mut grants = auth.grant();
        while grants.peek().is_some_and(|g| g.subscribe.matches(path)) {
            grants.changed().await.unwrap().unwrap();
        }
        assert!(grants.peek().unwrap().subscribe.matches(MAIN));
        if let Ok(retained) = media.request(path, output.lower.identity.clone()).await
            && let Ok(track) = retained.track(&output.lower.name)
            && let Ok(mut subscriber) = track.subscribe(track::Subscription::default()).await
        {
            let next = subscriber.recv_group().await;
            assert!(!matches!(next, Ok(Some(_))));
        }
        let retry = async {
            let choice = next_choice(&mut routes, &current).await;
            let mut active = choice.watch(&media, &current, deadline).await.unwrap();
            drop(first);
            assert_eq!(readers.borrow().count, 1);
            // A failed low encoder closes only its own broadcast. No source
            // frame, retry, transport reconnect or new main reader is needed.
            drop(route);
            assert!(!matches!(active.video().recv_group().await, Ok(Some(_))));
        };
        let (result, ()) = tokio::join!(link.serve_choice(&output, deadline), retry);
        result.unwrap();
        assert_eq!(link.generation, 2);
        assert_eq!(readers.borrow().count, 0);
        assert!(screen.is_announced());
        send(&mut main, 4);
        send(&mut audio, 5);
        receive(&mut high, 4).await;
        receive(&mut sound, 5).await;
    }).await.expect("same-link reentry stalled");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn inspecting_a_choice_cannot_grant_video_or_expose_it_on_another_link() {
    moq_tokio::crypto::install_default();
    tokio::time::timeout(Duration::from_secs(6), async {
        let origin = moq_tokio::origin::spawn();
        let screen = origin.route(MAIN, origin::RouteOptions::hidden()).unwrap();
        screen.announce().unwrap();
        let (_route, lower, _video) = LowerOutput::open(&origin, screen.broadcast(), Default::default()).unwrap();
        let (tx, readers) = watch::channel(PayloadReaders::default());
        let output = Output::new(lower, LowerGate::new((1920, 1080)).unwrap().offer(), Arc::new(tx));
        let (mut owner, peer) = connect(&origin, &screen, false).await;
        let (_other, outsider) = connect(&origin, &screen, true).await;
        let current = peer.resolve(MAIN, screen.identity()).await;
        let other = outsider.resolve(MAIN, screen.identity()).await;
        let media = peer.media.consume();
        let inspect = async {
            let mut routes = media.routes();
            let event = loop {
                let event = routes.next().await.unwrap();
                if choice::Choice::announced(&current, &event).is_some() {
                    break event;
                }
            };
            let path = event.announce.prefix.as_str();
            let id = event.announce.route.identity().clone();
            assert!(outsider.media.consume().request(path, id.clone()).await.is_err());
            // Even another connection to the same screen cannot reuse the click.
            let option = choice::Choice::announced(&current, &event).unwrap();
            assert!(option.watch(&media, &other, Instant::now()+Duration::from_secs(1)).await.is_err());
            let control = media.request(path, id).await.unwrap();
            let mut headers = control.meta("watch").unwrap().subscribe(None).await.unwrap();
            assert!(headers.recv_group().await.unwrap().is_some());
            assert!(media.request(output.lower.broadcast.info().path.as_str(), output.lower.identity.clone()).await.is_err());
        };
        tokio::select! {
            result = owner.serve_choice(&output, Instant::now()+Duration::from_secs(4)) => panic!("unexpected grant result: {result:?}"),
            () = inspect => (),
        }
        assert_eq!(owner.generation, 0);
        assert_eq!(readers.borrow().count, 0);
    }).await.expect("inspecting a choice stalled");
}

pub(crate) async fn before_share(
    sharing: &sharing::Sharing,
    outgoing: bool,
) -> (impl Send + use<>, Viewer) {
    let bind: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let mut settings = moq_tokio::listen::Config::default();
    settings.bind = Some(moq_tokio::listen::Bind::Addr(bind));
    settings.tls.generate = vec!["localhost".into()];
    let server = settings.init(moq_tokio::quic::Config::default()).unwrap();
    let addr = server.local_addr().unwrap();
    let config = config(
        server
            .certificates()
            .fingerprints()
            .into_iter()
            .next()
            .unwrap(),
    );
    let mut listener = server.listen().await.unwrap();
    let media = crate::nearby_ingress::with_choices(&moq_tokio::origin::spawn()).unwrap();

    let url: url::Url = format!("moqt://{addr}{PATH}").parse().unwrap();
    let screens = crate::nearby_quality::transport::Screens::new(
        sharing.origin(),
        &moq_tokio::origin::spawn(),
    )
    .unwrap();
    if outgoing {
        let address = connect::Addr::pinned(url, [addr]).unwrap();
        let targets = Addrs::new(address);
        assert!(direct_target(&config, &targets, PATH));
        let (dial, reconnect) = screens.dial(config, targets, PATH, Some(sharing)).unwrap();
        assert_eq!(
            reconnect,
            crate::nearby_quality::transport::Reconnect::Owner
        );
        let request = listener.accept().await.unwrap();
        assert_eq!(request.path(), PATH);
        let (remote, local) = tokio::join!(request.with_subscriber(media.clone()).ok(), dial);
        return (
            Transport::Outbound(local.unwrap()),
            Viewer {
                _listener: listener,
                media,
                transport: Transport::Inbound(remote.unwrap()),
            },
        );
    }
    let dial = config
        .init(Default::default())
        .unwrap()
        .with_reconnect(false)
        .with_subscriber(media.clone())
        .connect(url);
    let request = listener.accept().await.unwrap();
    assert_eq!(request.path(), PATH);
    let (local, remote) = tokio::join!(screens.accept(request, Some(sharing)), dial);
    let local = local.unwrap();
    let viewer = Viewer {
        _listener: listener,
        media,
        transport: Transport::Outbound(remote.unwrap()),
    };
    (Transport::Inbound(local), viewer)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_connected_peer_can_select_after_start_and_leave_without_another_frame() {
    moq_tokio::crypto::install_default();
    tokio::time::timeout(Duration::from_secs(8), async {
        let origin = moq_tokio::origin::spawn();
        let sharing = sharing::Sharing::new(&origin);
        for outgoing in [false, true] {
            let (_local, viewer) = before_share(&sharing, outgoing).await;
            let screen = origin.route(MAIN, origin::RouteOptions::hidden()).unwrap();
            let mut audio = prepare(screen.broadcast(), "original.opus");
            screen.announce().unwrap();
            let current = viewer.resolve(MAIN, screen.identity()).await;
            let mut sound = viewer.watch(MAIN, screen.identity(), "original.opus").await;
            let (route, lower, _video) =
                LowerOutput::open(&origin, screen.broadcast(), Default::default()).unwrap();
            let (tx, mut readers) = watch::channel(PayloadReaders::default());
            let output = Output::new(
                lower,
                LowerGate::new((1920, 1080)).unwrap().offer(),
                Arc::new(tx),
            );
            let previous = sharing.register(&screen, output).unwrap();
            let media = viewer.media.consume();
            let mut routes = media.routes();
            let deadline = Instant::now() + Duration::from_secs(4);
            let viewing = next_choice(&mut routes, &current)
                .await
                .watch(&media, &current, deadline)
                .await
                .unwrap();
            assert_eq!(readers.borrow().count, 1);
            send(&mut audio, 1);
            receive(&mut sound, 1).await;
            drop(viewing);
            readers.wait_for(|r| r.count == 0).await.unwrap();
            drop(route);
            let (_second, lower, _next_video) =
                LowerOutput::open(&origin, screen.broadcast(), Default::default()).unwrap();
            let (tx, mut readers) = watch::channel(PayloadReaders::default());
            let output = Output::new(
                lower,
                LowerGate::new((1920, 1080)).unwrap().offer(),
                Arc::new(tx),
            );
            let registration = sharing.register(&screen, output).unwrap();
            drop(previous);
            let mut again = next_choice(&mut routes, &current)
                .await
                .watch(&media, &current, deadline)
                .await
                .unwrap();
            assert_eq!(readers.borrow().count, 1);
            drop(registration);
            assert!(again.video().recv_group().await.is_err());
            readers.wait_for(|r| r.count == 0).await.unwrap();
            send(&mut audio, 2);
            receive(&mut sound, 2).await;
            viewer.abort();
            sharing.disconnected().await;
        }
    })
    .await
    .expect("idle Nearby listener stalled");
}
