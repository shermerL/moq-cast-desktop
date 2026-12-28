//! One control shared by the three native players. The UI holds no subscription.
use crate::nearby_decode::{LowerPicture, selection::Source};
use crate::nearby_quality::playback::Display;
use moqcast_ui::v2::WatchQuality;

pub(crate) fn action<F: LowerPicture, R>(
    source: Option<&Source>,
    display: &Display<F, R>,
    view: u64,
) -> Option<WatchQuality> {
    if let Some((id, visible)) = display.selection(view) {
        return Some(if visible {
            WatchQuality::Original(id)
        } else {
            WatchQuality::Cancel(id)
        });
    }
    if !display.can_prepare(view) {
        return None;
    }
    source?.available().map(WatchQuality::Offer720)
}

pub(crate) fn apply<F: LowerPicture + Send + Sync + 'static, R>(
    source: Option<&Source>,
    display: &mut Display<F, R>,
    view: u64,
    requested: WatchQuality,
    wake: impl Fn() + Clone + Send + Sync + 'static,
) {
    if action(source, display, view) != Some(requested) {
        return;
    }
    match requested {
        WatchQuality::Offer720(id) => {
            if let Some(source) = source {
                source.select(id, view, display, wake);
            }
        }
        WatchQuality::Original(_) | WatchQuality::Cancel(_) => {
            if let (Some(source), WatchQuality::Cancel(id)) = (source, requested) {
                source.cancel(id);
            }
            display.retire();
            wake();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nearby_decode::selection::Menu;
    use crate::nearby_quality::{
        LowerGate, LowerOutput, PayloadReaders,
        link::{Output, tests::connect},
    };
    use crate::nearby_timing::Timeline;
    use moq_net::origin;
    use moq_video::Size;
    use std::sync::Arc;
    use tokio::{
        sync::{Notify, watch},
        time::{Duration, Instant},
    };

    struct Original;

    impl crate::nearby_quality::playback::Picture for Original {
        fn view(&self) -> u64 {
            1
        }
        fn decoder(&self) -> u64 {
            2
        }
        fn pts_us(&self) -> Option<u128> {
            Some(10)
        }
    }

    impl LowerPicture for Original {
        fn from_lower(_: moq_video::Frame, _: u64, _: u64, _: u64) -> anyhow::Result<Self> {
            panic!("no lower frames published")
        }
    }

    #[tokio::test]
    async fn cancelling_before_the_request_leaves_a_fresh_manual_choice() {
        use moqcast_ui::v2::WatchQuality::{Cancel, Offer720};

        moq_tokio::crypto::install_default();
        tokio::time::timeout(Duration::from_secs(6), async {
            let origin = moq_tokio::origin::spawn();
            let path = "moqcast.screen/desktop";
            let screen = origin.route(path, origin::RouteOptions::hidden()).unwrap();
            screen.announce().unwrap();
            let (_route, lower, _video) =
                LowerOutput::open(&origin, screen.broadcast(), Default::default()).unwrap();
            let (tx, mut readers) = watch::channel(PayloadReaders::default());
            let output = Output::new(
                lower,
                LowerGate::new((1920, 1080)).unwrap().offer(),
                Arc::new(tx),
            );
            let (mut link, peer) = connect(&origin, &screen, false).await;
            let current = peer.resolve(path, screen.identity()).await;
            let changed = Arc::new(Notify::new());
            let wake = changed.clone();
            let menu = Menu::observe(Some(&peer.media.consume()), &current, move || {
                wake.notify_one()
            })
            .unwrap();
            let clock = Timeline::default();
            let source = menu.frame(clock.clock(), Size::new(1920, 1080)).unwrap();
            let mut display = Display::<Original, ()>::default();
            display.sync(Some(1));
            display.committed(&Original);
            let check = async {
                changed.notified().await;
                let old = source.available().unwrap();
                // No yield on this single-thread runtime: the publisher
                // cannot observe the first click before we cancel it.
                let signal = changed.clone();
                apply(Some(&source), &mut display, 1, Offer720(old), move || {
                    signal.notify_one()
                });
                assert_eq!(action(Some(&source), &display, 1), Some(Cancel(old)));
                apply(Some(&source), &mut display, 1, Cancel(old), || {});
                assert!(display.can_prepare(1));
                changed.notified().await;
                let fresh = source
                    .available()
                    .expect("the offer must survive cancellation");
                assert_ne!(old, fresh);
                apply(Some(&source), &mut display, 1, Offer720(old), || {});
                assert_eq!(action(Some(&source), &display, 1), Some(Offer720(fresh)));
                assert!(!readers.has_changed().unwrap());
                apply(Some(&source), &mut display, 1, Offer720(fresh), || {});
                apply(Some(&source), &mut display, 1, Cancel(old), || {});
                readers.changed().await.unwrap();
                assert_eq!(action(Some(&source), &display, 1), Some(Cancel(fresh)));
                display.sync(None);
            };
            let (done, ()) = tokio::join!(
                link.serve_choice(&output, Instant::now() + Duration::from_secs(4)),
                check
            );
            done.unwrap();
            assert!(readers.has_changed().unwrap());
        })
        .await
        .expect("manual re-entry failed");
    }
}
