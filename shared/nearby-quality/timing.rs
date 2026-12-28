//! An optional decoded picture borrows the original scheduler's next deadline.
//! Only that scheduler advances the clock. No second audio reader or timer.
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot, watch};

#[derive(Clone, Copy)]
enum Original {
    Reading,
    Parked(u64),
    ResumeAfter(u128),
}

struct Pending {
    pts: Duration,
    received: Instant,
    present: Box<dyn FnOnce() + Send>,
    done: oneshot::Sender<()>,
}

pub(crate) struct Timeline {
    source: mpsc::Sender<Pending>,
    inbox: mpsc::Receiver<Pending>,
    waiting: Option<Pending>,
    original: watch::Sender<Original>,
    changes: watch::Receiver<Original>,
}

#[derive(Clone)]
pub(crate) struct Clock {
    source: mpsc::WeakSender<Pending>,
    original: watch::Sender<Original>,
}

impl Default for Timeline {
    fn default() -> Self {
        let (source, inbox) = mpsc::channel(1);
        let (original, changes) = watch::channel(Original::Reading);
        Self {
            original,
            changes,
            source,
            inbox,
            waiting: None,
        }
    }
}

pub(crate) enum Decision {
    Present,
    Skip,
    Wait(Instant),
}

impl Timeline {
    pub(crate) fn clock(&self) -> Clock {
        Clock {
            source: self.source.downgrade(),
            original: self.original.clone(),
        }
    }

    pub(crate) fn lower_visible(&self) -> bool {
        matches!(*self.changes.borrow(), Original::Parked(_))
    }

    // A fresh live subscription may first decode the beginning of its group.
    // Keep those frames out of the scheduler and off the presentation clock.
    pub(crate) fn accepts_original(&self, pts: Duration) -> bool {
        match *self.changes.borrow() {
            Original::Reading => true,
            Original::Parked(_) => false,
            Original::ResumeAfter(last) => pts.as_micros() > last,
        }
    }

    // Polled in the same select as audio changes and the primary video.
    // A withdrawn request frees its picture even if capture stays still.
    pub(crate) async fn changed(&mut self) {
        tokio::select! {
            _ = self.changes.changed() => {}
            () = async {
                if let Some(pending) = &mut self.waiting {
                    pending.done.closed().await;
                    self.waiting = None;
                } else {
                    self.waiting = self.inbox.recv().await;
                }
            } => {}
        }
    }

    pub(crate) fn advance(
        &mut self,
        primary: Option<Instant>,
        decide: impl FnOnce(Duration, Instant) -> Decision,
    ) -> Option<Instant> {
        // Take an already decoded alternative before the original for this
        // same tick is forwarded to the renderer.
        let Some(pending) = self.waiting.take().or_else(|| self.inbox.try_recv().ok()) else {
            return primary;
        };
        if pending.done.is_closed() {
            return primary;
        }
        match decide(pending.pts, pending.received) {
            Decision::Wait(deadline) => {
                self.waiting = Some(pending);
                return Some(primary.map_or(deadline, |other| other.min(deadline)));
            }
            Decision::Present => (pending.present)(),
            Decision::Skip => {}
        }
        let _ = pending.done.send(());
        primary
    }
}

impl Clock {
    pub(crate) fn bind<F>(&self, reader: &crate::nearby_quality::playback::Reader<F>) {
        use crate::nearby_quality::playback::Handoff;
        let original = self.original.clone();
        let id = reader.decoder;
        reader.on_handoff(move |event| match event {
            Handoff::Visible => {
                original.send_replace(Original::Parked(id));
            }
            Handoff::Retired { last_pts_us } => {
                original.send_if_modified(|state| {
                    if !matches!(state, Original::Parked(active) if *active == id) {
                        return false;
                    }
                    *state = Original::ResumeAfter(last_pts_us);
                    true
                });
            }
        });
    }

    pub(crate) fn is_open(&self) -> bool {
        self.source
            .upgrade()
            .is_some_and(|source| !source.is_closed())
    }

    pub(crate) async fn closed(&self) {
        if let Some(source) = self.source.upgrade() {
            source.closed().await;
        }
    }

    pub(crate) async fn schedule(&self, pts: Duration, present: impl FnOnce() + Send + 'static) {
        let Some(source) = self.source.upgrade() else {
            return;
        };
        let (done, response) = oneshot::channel();
        let request = Pending {
            pts,
            received: Instant::now(),
            present: Box::new(present),
            done,
        };
        if source.send(request).await.is_ok() {
            let _ = response.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_a_presented_lower_picture_retires_the_original() {
        use crate::nearby_quality::playback::{Display, Picture};
        use std::sync::Arc;

        struct Image(u64, u128);
        impl Picture for Image {
            fn view(&self) -> u64 {
                1
            }
            fn decoder(&self) -> u64 {
                self.0
            }
            fn pts_us(&self) -> Option<u128> {
                Some(self.1)
            }
        }
        let mut lower = Timeline::default();
        let mut display = Display::<Image, u128>::default();
        display.sync(Some(1));
        display.committed(&Image(1, 10));
        let failed = display.prepare(1, 2, || {}).unwrap();
        lower.clock().bind(&failed);
        assert!(failed.due(Arc::new(Image(2, 11))));
        display.poll(None, |_, _| false);
        assert!(!lower.lower_visible());

        let current = display.prepare(1, 3, || {}).unwrap();
        lower.clock().bind(&current);
        for pts in [12, 18] {
            assert!(current.due(Arc::new(Image(3, pts))));
            if pts == 12 {
                assert!(!lower.lower_visible());
            }
            display.poll(None, |image, output| {
                *output = Some(image.1);
                true
            });
        }
        lower.changed().await;
        assert!(lower.lower_visible());
        drop(failed);
        assert!(!lower.accepts_original(Duration::from_micros(19)));

        current.close();
        lower.changed().await;
        display.sync(Some(1));
        assert!(!lower.lower_visible());
        for pts in [10, 12, 18] {
            assert!(!lower.accepts_original(Duration::from_micros(pts)));
        }
        assert_eq!(display.output(), Some(&18));
        assert!(lower.accepts_original(Duration::from_micros(19)));
        display.committed(&Image(4, 19));
        assert!(display.output().is_none());
    }

    #[tokio::test]
    async fn withdrawal_cancels_a_wait_without_a_new_frame() {
        let mut timeline = Timeline::default();
        let clock = timeline.clock();
        let at = Instant::now();
        let mut waiting = Box::pin(clock.schedule(Duration::from_secs(1), || panic!("withdrawn")));
        tokio::select! {
            () = &mut waiting => panic!("released early"),
            () = timeline.changed() => {}
        }
        assert_eq!(timeline.advance(None, |_, _| Decision::Wait(at)), Some(at));
        drop(waiting);
        timeline.changed().await;
        assert_eq!(timeline.advance(None, |_, _| panic!("stale frame")), None);

        let read = clock.schedule(Duration::ZERO, || {});
        let resume = async {
            timeline.changed().await;
            timeline.advance(None, |_, _| Decision::Present);
        };
        tokio::join!(read, resume);
    }
}
