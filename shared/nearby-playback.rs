//! One owner per scene and source clock. The transport authenticates a new
//! watch before prepare. Only the renderer can commit a decoded picture.
enum State<W> {
    Original,
    Preparing(W),
    Lower(W),
    Ended,
}

pub(crate) struct Playback<W> {
    state: State<W>,
    last: u128,
}

impl<W: Eq + Copy> Playback<W> {
    pub(crate) fn from_original(presented_pts: u128) -> Self {
        Self {
            state: State::Original,
            last: presented_pts,
        }
    }

    pub(crate) fn prepare(&mut self, watch: W) -> bool {
        if !matches!(self.state, State::Original) {
            return false;
        }
        self.state = State::Preparing(watch);
        true
    }

    // The presentation clock survives replacing the original decoder.
    fn accepts_original(&self, pts: u128) -> bool {
        !matches!(self.state, State::Ended | State::Lower(_)) && pts > self.last
    }

    pub(crate) fn original(&mut self, pts: u128) -> bool {
        if !self.accepts_original(pts) {
            return false;
        }
        self.last = pts;
        true
    }

    // Only call with a presentable picture. A failed handoff leaves the
    // original active and does not advance the presentation clock.
    pub(crate) fn lower(&mut self, watch: &W, pts: u128, present: impl FnOnce() -> bool) -> bool {
        if pts <= self.last {
            return false;
        }
        let (State::Preparing(active) | State::Lower(active)) = &self.state else {
            return false;
        };
        if active != watch || !present() {
            return false;
        }
        self.last = pts;
        self.state = State::Lower(*watch);
        true
    }

    pub(crate) fn withdraw(&mut self, watch: &W) -> bool {
        let (State::Preparing(active) | State::Lower(active)) = &self.state else {
            return false;
        };
        if active != watch {
            return false;
        }
        self.state = State::Original;
        true
    }

    pub(crate) fn end(&mut self) {
        self.state = State::Ended;
    }
}

use std::sync::{Arc, Mutex, Weak};

pub(crate) trait Picture {
    fn view(&self) -> u64;
    fn decoder(&self) -> u64;
    fn pts_us(&self) -> Option<u128>;
}

pub(crate) enum Handoff {
    Visible,
    Retired { last_pts_us: u128 },
}

// One bounded slot per authenticated read. Old callbacks only retain a weak
// reference to that read, even if both decoder and view numbers are reused.
struct Slot<F> {
    due: Option<Arc<F>>,
    closed: bool,
    wake: Arc<dyn Fn() + Send + Sync>,
    worker: Option<std::task::Waker>,
    handoff: Option<Box<dyn Fn(Handoff) + Send>>,
    last_visible: Option<u128>,
}

impl<F> Slot<F> {
    fn presented(&mut self, pts: u128) {
        if !self.closed
            && self.last_visible.replace(pts).is_none()
            && let Some(notify) = &self.handoff
        {
            notify(Handoff::Visible);
        }
    }

    fn release(&mut self) {
        if let (Some(notify), Some(last_pts_us)) = (self.handoff.take(), self.last_visible.take()) {
            notify(Handoff::Retired { last_pts_us });
        }
    }
}

impl<F> Drop for Slot<F> {
    fn drop(&mut self) {
        self.release();
        // Retiring a display must release a static subscription too.
        if let Some(worker) = self.worker.take() {
            worker.wake();
        }
    }
}

pub(crate) struct Reader<F> {
    slot: Weak<Mutex<Slot<F>>>,
    pub(crate) view: u64,
    pub(crate) decoder: u64,
}

impl<F: Picture> Reader<F> {
    // Called by the lower scheduler, after conversion, using the original
    // source timebase and audio anchor.
    pub(crate) fn due(&self, frame: Arc<F>) -> bool {
        if frame.view() != self.view || frame.decoder() != self.decoder {
            return false;
        }
        let Some(slot) = self.slot.upgrade() else {
            return false;
        };
        let mut slot = slot.lock().unwrap();
        if slot.closed {
            return false;
        }
        let Some(pts) = frame.pts_us() else {
            drop(slot);
            self.close();
            return false;
        };
        if slot
            .due
            .as_ref()
            .and_then(|f| f.pts_us())
            .is_some_and(|last| pts <= last)
        {
            return false;
        }
        slot.due = Some(frame);
        let wake = slot.wake.clone();
        drop(slot);
        wake();
        true
    }
}

impl<F> Reader<F> {
    // Bind before the first lower read. A decode, queue insertion or failed
    // texture update must never interrupt the original reader.
    pub(crate) fn on_handoff(&self, notify: impl Fn(Handoff) + Send + 'static) {
        if let Some(slot) = self.slot.upgrade() {
            slot.lock().unwrap().handoff = Some(Box::new(notify));
        }
    }

    /// The sole decode task waits here alongside its frame read. Holding
    /// only a weak reference lets a scene change wake it without a new frame.
    #[cfg_attr(
        not(test),
        allow(dead_code, reason = "internal Nearby video selection")
    )]
    pub(crate) async fn retired(&self) {
        std::future::poll_fn(|cx| {
            use std::task::Poll;
            let Some(slot) = self.slot.upgrade() else {
                return Poll::Ready(());
            };
            let mut slot = slot.lock().unwrap();
            if slot.closed {
                return Poll::Ready(());
            }
            slot.worker = Some(cx.waker().clone());
            Poll::Pending
        })
        .await
    }

    // Explicit cancellation also works when a decoder callback retains an Arc.
    pub(crate) fn close(&self) {
        if let Some(slot) = self.slot.upgrade() {
            let mut slot = slot.lock().unwrap();
            if slot.closed {
                return;
            }
            slot.closed = true;
            slot.release();
            let worker = slot.worker.take();
            let wake = slot.wake.clone();
            drop(slot);
            if let Some(worker) = worker {
                worker.wake();
            }
            wake();
        }
    }
}

impl<F> Drop for Reader<F> {
    fn drop(&mut self) {
        self.close();
    }
}

// Only the UI owner changes the displayed output. An absent clock keeps
// single-stream playback (including its existing timestamp policy) intact.
pub(crate) struct Display<F, R> {
    view: Option<u64>,
    baseline: Option<u128>,
    clock: Option<Playback<u64>>,
    slot: Option<Arc<Mutex<Slot<F>>>>,
    output: Option<R>,
}

impl<F, R> Default for Display<F, R> {
    fn default() -> Self {
        Self {
            view: None,
            baseline: None,
            clock: None,
            slot: None,
            output: None,
        }
    }
}

impl<F: Picture, R> Display<F, R> {
    pub(crate) fn sync(&mut self, view: Option<u64>) {
        if self.view != view {
            if let Some(clock) = &mut self.clock {
                clock.end();
            }
            *self = Self {
                view,
                ..Self::default()
            };
        }
        // Release before evaluating an already buffered original, even when
        // there is no subsequent video frame to wake the UI.
        if self
            .slot
            .as_ref()
            .is_some_and(|slot| slot.lock().unwrap().closed)
        {
            self.retire();
        }
    }

    pub(crate) fn selection(&self, view: u64) -> Option<(u64, bool)> {
        if self.view != Some(view) {
            return None;
        }
        match self.clock.as_ref()?.state {
            State::Preparing(id) => Some((id, false)),
            State::Lower(id) => Some((id, true)),
            State::Original | State::Ended => None,
        }
    }

    pub(crate) fn can_prepare(&self, view: u64) -> bool {
        self.view == Some(view)
            && self.baseline.is_some()
            && self.output.is_none()
            && self.slot.is_none()
    }

    pub(crate) fn retire(&mut self) {
        if let Some(clock) = &mut self.clock
            && let State::Preparing(id) | State::Lower(id) = clock.state
        {
            clock.withdraw(&id);
        }
        self.slot = None;
    }

    // Only the owner that verified the scene and common clock may open a
    // reader. Allocate a new decoder generation on every read.
    pub(crate) fn prepare(
        &mut self,
        view: u64,
        decoder: u64,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Option<Reader<F>> {
        if !self.can_prepare(view) {
            return None;
        }
        let baseline = self.baseline?;
        let clock = self
            .clock
            .get_or_insert_with(|| Playback::from_original(baseline));
        if !clock.prepare(decoder) {
            return None;
        }
        let slot = Arc::new(Mutex::new(Slot {
            due: None,
            closed: false,
            wake: Arc::new(wake),
            worker: None,
            handoff: None,
            last_visible: None,
        }));
        let reader = Reader {
            slot: Arc::downgrade(&slot),
            view,
            decoder,
        };
        self.slot = Some(slot);
        Some(reader)
    }

    // A decoder change can take away the shared clock. Return to the
    // original presentation policy instead of pinning an old lower texture.
    // Keep it visible until the original presenter actually accepts a frame.
    pub(crate) fn accepts(&mut self, original: &F) -> bool {
        if self.view == Some(original.view()) && self.clock.is_some() && original.pts_us().is_none()
        {
            self.retire();
            self.clock = None;
            self.baseline = None;
        }
        self.clock.as_ref().is_none_or(|clock| {
            Some(original.view()) == self.view
                && original
                    .pts_us()
                    .is_some_and(|pts| clock.accepts_original(pts))
        })
    }

    // Called after successful texture registration/update, never at decode.
    pub(crate) fn committed(&mut self, original: &F) {
        if Some(original.view()) != self.view {
            return;
        }
        self.baseline = original.pts_us();
        if let Some(clock) = &mut self.clock {
            let advanced = clock.original(self.baseline.expect("checked timestamp"));
            debug_assert!(advanced);
        }
        self.output = None;
    }

    pub(crate) fn output(&self) -> Option<&R> {
        self.output.as_ref()
    }

    // Both decoders can finish the same source frame before this paint.
    // Prefer a requested switch on a tie, but never fall behind a newer
    // original while preparing. After the switch only lower frames compete.
    pub(crate) fn poll(
        &mut self,
        original: Option<&F>,
        present: impl FnOnce(&F, &mut Option<R>) -> bool,
    ) {
        let (Some(slot), Some(clock)) = (&self.slot, &mut self.clock) else {
            return;
        };
        let (closed, due) = {
            let mut slot = slot.lock().unwrap();
            (slot.closed, slot.due.take())
        };

        let mut failed = closed;
        if !closed && let Some(frame) = due {
            let pts = frame.pts_us().expect("checked at enqueue");
            if let Some(main) = original.filter(|main| Some(main.view()) == self.view) {
                let Some(main_pts) = main.pts_us() else {
                    // accepts() restores the original policy for an untimed frame.
                    return;
                };
                if matches!(clock.state, State::Preparing(_)) && pts < main_pts {
                    return;
                }
            }
            if clock.lower(&frame.decoder(), pts, || {
                failed = !present(&frame, &mut self.output);
                !failed
            }) {
                slot.lock().unwrap().presented(pts);
            }
        }
        if failed {
            let wake = slot.lock().unwrap().wake.clone();
            self.retire();
            wake();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Playback;
    #[test]
    fn admissions_do_not_move_the_picture() {
        let mut p = Playback::from_original(0);
        assert!(p.prepare(1));
        assert!(!p.prepare(2));
        assert!(p.original(10));
        assert!(!p.lower(&1, 9, || panic!()));
        assert!(!p.lower(&1, 11, || false));
        assert!(p.original(11));
        assert!(p.withdraw(&1));
        assert!(p.prepare(2));
        assert!(!p.withdraw(&1));
        assert!(!p.lower(&1, 40, || panic!()));
        assert!(p.lower(&2, 12, || true));
        assert!(!p.original(40));
        assert!(p.lower(&2, 13, || true));
        assert!(p.withdraw(&2));
        assert!(!p.original(13));
        assert!(p.original(14));
    }
    #[test]
    fn a_new_scene_has_its_own_clock() {
        let mut a = Playback::from_original(500);
        assert!(a.prepare(("A", 1)));
        a.end();
        assert!(!a.withdraw(&("A", 1)));
        assert!(!a.lower(&("A", 1), 501, || panic!()));
        assert!(!a.original(502));
        assert!(!a.prepare(("B", 1)));
        let mut b = Playback::from_original(0);
        assert!(b.prepare(("B", 1)));
        assert!(!b.lower(&("A", 1), 501, || panic!()));
        assert!(b.lower(&("B", 1), 1, || true));
    }
}

#[cfg(test)]
mod display_tests {
    use super::*;
    struct Frame(u64, u64, Option<u128>);
    impl Picture for Frame {
        fn view(&self) -> u64 {
            self.0
        }
        fn decoder(&self) -> u64 {
            self.1
        }
        fn pts_us(&self) -> Option<u128> {
            self.2
        }
    }
    type Screen = Display<Frame, u128>;
    fn scene() -> Screen {
        let mut s = Screen::default();
        s.sync(Some(1));
        s.committed(&Frame(1, 1, Some(6)));
        s
    }
    fn lower(t: u128) -> Arc<Frame> {
        Arc::new(Frame(1, 2, Some(t)))
    }
    fn draw(f: &Frame, out: &mut Option<u128>) -> bool {
        *out = f.2;
        true
    }

    #[test]
    fn retirement_wakes_a_parked_decoder_even_on_a_static_scene() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::task::{Context, Wake, Waker};
        struct Parked(AtomicBool);
        impl Wake for Parked {
            fn wake(self: Arc<Self>) {
                self.0.store(true, Ordering::Release);
            }
        }
        for close in [true, false] {
            let mut display = scene();
            let reader = display.prepare(1, 2, || {}).unwrap();
            let parked = Arc::new(Parked(AtomicBool::new(false)));
            let waker = Waker::from(parked.clone());
            let mut cx = Context::from_waker(&waker);
            let mut wait = std::pin::pin!(reader.retired());
            assert!(wait.as_mut().poll(&mut cx).is_pending());
            if close {
                reader.close();
            } else {
                display.sync(None);
            }
            assert!(parked.0.load(Ordering::Acquire));
            assert!(wait.as_mut().poll(&mut cx).is_ready());
            assert!(!reader.due(lower(15)));
        }
    }

    #[test]
    fn same_view_due_only_and_strict_return() {
        let mut s = scene();
        assert!(s.prepare(2, 2, || {}).is_none());
        assert!(s.can_prepare(1));
        let r = s.prepare(1, 2, || {}).unwrap();
        assert_eq!(s.selection(1), Some((2, false)));
        assert_eq!(s.selection(2), None);
        assert!(!r.due(Arc::new(Frame(2, 2, Some(80)))));
        assert!(!r.due(Arc::new(Frame(1, 3, Some(80)))));
        for pts in [3, 6] {
            assert!(r.due(lower(pts)));
            s.poll(None, |_, _| panic!());
        }
        let main = Frame(1, 1, Some(8));
        assert!(s.accepts(&main));
        s.committed(&main);
        assert!(r.due(lower(9)));
        assert!(!r.due(lower(8)));
        s.poll(None, draw);
        assert_eq!(s.output(), Some(&9));
        let next = Frame(1, 1, Some(12));
        assert!(!s.accepts(&next));
        r.close();
        s.sync(Some(1));
        assert!(!s.accepts(&Frame(1, 1, Some(9))));
        assert_eq!(s.output(), Some(&9));
        assert!(s.accepts(&next));
        s.committed(&next);
        assert!(s.output().is_none());
        let current = s.prepare(1, 2, || {}).unwrap();
        assert!(!r.due(lower(99)));
        r.close();
        assert!(current.due(lower(13)));
        s.poll(None, draw);
        assert_eq!(s.output(), Some(&13));
    }

    #[test]
    fn pending_switch_skips_older_frames_and_wins_an_uncommitted_tie() {
        let mut screen = scene();
        let reader = screen.prepare(1, 2, || {}).unwrap();
        let newer = Frame(1, 1, Some(10));
        assert!(reader.due(lower(9)));
        screen.poll(Some(&newer), |_, _| panic!("behind original"));
        assert!(screen.accepts(&newer));
        screen.committed(&newer);

        let same = Frame(1, 1, Some(12));
        assert!(reader.due(lower(12)));
        screen.poll(Some(&same), draw);
        assert_eq!(screen.output(), Some(&12));
        assert!(!screen.accepts(&same));

        // The primary decoder stays warm without dictating the selected rate.
        assert!(reader.due(lower(14)));
        screen.poll(Some(&Frame(1, 1, Some(15))), draw);
        assert_eq!(screen.output(), Some(&14));
    }

    #[test]
    fn render_failure_does_not_commit_or_kill_main() {
        let mut s = scene();
        let r = s.prepare(1, 2, || {}).unwrap();
        assert!(r.due(lower(30)));
        s.poll(None, |_, _| false);
        assert!(s.output().is_none());
        assert!(!r.due(lower(40)));
        let current = s.prepare(1, 2, || {}).unwrap();
        assert!(current.due(lower(10)));
        s.poll(None, draw);
        assert!(current.due(lower(15)));
        s.poll(None, |_, _| false);
        assert_eq!(s.output(), Some(&10));
        assert!(s.accepts(&Frame(1, 1, Some(11))));
    }

    #[test]
    fn unknown_times_keep_original_and_no_default_filter() {
        let mut s = scene();
        assert!(s.accepts(&Frame(1, 1, Some(5))));
        let r = s.prepare(1, 2, || {}).unwrap();
        assert!(!r.due(Arc::new(Frame(1, 2, None))));
        s.poll(None, |_, _| panic!());
        let r = s.prepare(1, 2, || {}).unwrap();
        assert!(r.due(lower(15)));
        let no_pts = Frame(1, 1, None);
        assert!(s.accepts(&no_pts));
        s.committed(&no_pts);
        s.poll(None, |_, _| panic!());
        assert!(s.prepare(1, 2, || {}).is_none());
    }

    #[test]
    fn losing_the_source_clock_after_switch_still_allows_the_original_to_resume() {
        let mut s = scene();
        let reader = s.prepare(1, 2, || {}).unwrap();
        assert!(reader.due(lower(12)));
        s.poll(None, draw);
        reader.close();
        s.sync(Some(1));
        let replacement = Frame(1, 3, None);
        assert!(s.accepts(&replacement));
        assert_eq!(s.output(), Some(&12));
        s.committed(&replacement);
        assert!(s.output().is_none());
        assert!(!reader.due(lower(20)));
        assert!(s.prepare(1, 4, || {}).is_none());
    }

    #[test]
    fn stop_discards_queued_frame_and_late_completion() {
        let mut s = scene();
        let r = s.prepare(1, 2, || {}).unwrap();
        assert!(r.due(lower(50)));
        drop(r);
        s.sync(Some(1));
        s.poll(None, |_, _| panic!());
        let r = s.prepare(1, 2, || {}).unwrap();
        assert!(r.due(lower(50)));
        s.sync(None);
        s.sync(Some(2));
        s.poll(None, |_, _| panic!());
        assert!(!r.due(lower(90)));
        assert!(s.prepare(2, 2, || {}).is_none());
        s.committed(&Frame(2, 1, Some(0)));
        let new = s.prepare(2, 2, || {}).unwrap();
        assert!(new.due(Arc::new(Frame(2, 2, Some(1)))));
        s.poll(None, draw);
        assert_eq!(s.output(), Some(&1));
    }
}

#[cfg(test)]
#[test]
fn static_exit_wakes_the_owner_without_another_frame() {
    use std::sync::mpsc;
    struct Still;
    impl Picture for Still {
        fn view(&self) -> u64 {
            1
        }
        fn decoder(&self) -> u64 {
            2
        }
        fn pts_us(&self) -> Option<u128> {
            Some(0)
        }
    }
    let mut s = Display::<Still, ()>::default();
    s.sync(Some(1));
    s.committed(&Still);
    let (tx, rx) = mpsc::channel();
    let r = s.prepare(1, 2, move || tx.send(()).unwrap()).unwrap();
    std::thread::spawn(move || {
        r.close();
    })
    .join()
    .unwrap();
    assert_eq!(rx.try_iter().count(), 1);
    s.sync(Some(1));
    assert!(s.prepare(1, 3, || {}).is_some());
}
