//! Geometry, admission and playback for one optional lower-quality Nearby video track.

#[path = "nearby-quality/transport.rs"]
pub(crate) mod transport;

#[path = "nearby-playback.rs"]
pub(crate) mod playback;

#[cfg_attr(
    not(test),
    allow(dead_code, reason = "internal grant for optional direct sharing")
)]
#[path = "nearby-quality/access.rs"]
pub(crate) mod access;
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "internal direct sharing, before interactive selection"
    )
)]
#[path = "nearby-quality/link.rs"]
pub(crate) mod link;
#[path = "nearby-quality/output.rs"]
mod output;
pub(crate) use output::{LowerOutput, LowerTrack};

use std::sync::Arc;

/// Fit the source inside the sender's limit in its own orientation. As in the
/// capture driver, only scaled dimensions are rounded down for 4:2:0.
pub(crate) fn fit_size(source: (u32, u32), maximum: (u32, u32)) -> Option<(u32, u32)> {
    let (w, h) = source;
    let (mut x, mut y) = maximum;
    if w.min(h) < 2 || x.min(y) < 2 {
        return None;
    }
    if (w >= h) != (x >= y) {
        std::mem::swap(&mut x, &mut y);
    }
    if w <= x && h <= y {
        return Some(source);
    }
    let (w, h, x, y) = (u64::from(w), u64::from(h), u64::from(x), u64::from(y));
    let (width, height) = if x * h <= y * w {
        (x, h * x / w)
    } else {
        (w * y / h, y)
    };
    (width >= 2 && height >= 2).then_some((width as u32 & !1, height as u32 & !1))
}

/// `main` is the actual output after applying the user's limit.
pub(crate) fn lower_size(main: (u32, u32)) -> Option<(u32, u32)> {
    fit_size(main, (1280, 720)).filter(|size| *size != main)
}

/// Local correlation only. The publication owner checks read access separately
/// and assigns a fresh media identity to each offer, even at the same size.
#[derive(Clone, Debug)]
pub(crate) struct Offer(Arc<()>);

impl PartialEq for Offer {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Offer {}

/// One uninterrupted period of confirmed payload demand. A watch channel can
/// coalesce a last departure and a new arrival into a single live snapshot.
/// Retain the period identity across overlapping readers, never across a gap.
#[derive(Default)]
pub(crate) struct PayloadReaders {
    period: Option<Arc<Offer>>,
    count: usize,
}

impl PayloadReaders {
    /// A worker may reuse the same notification channel across fresh offers.
    #[allow(
        dead_code,
        reason = "Linux reuses the channel; other platforms recreate it"
    )]
    pub(crate) fn clear_previous(&mut self, current: &Offer) -> bool {
        self.period.as_deref().is_some_and(|old| old != current) && self.set(None)
    }

    /// Use with send_if_modified on first arrival, last departure or replacement.
    #[cfg_attr(
        not(test),
        allow(dead_code, reason = "no production subscription owner yet")
    )]
    pub(crate) fn set(&mut self, offer: Option<Offer>) -> bool {
        if self.period.as_deref() == offer.as_ref() {
            return false;
        }
        self.count = usize::from(offer.is_some());
        self.period = offer.map(Arc::new);
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LowerAction {
    Wait,
    Start,
    Keep,
    Retire,
}

/// One offer owns at most one encoder attempt, including an in-flight open.
/// Losing the last viewer or permission retires it even without a new frame.
pub(crate) struct LowerGate {
    size: (u32, u32),
    offer: Offer,
    state: State,
}

enum State {
    Idle,
    Active(Arc<Offer>),
    Retired,
}

impl LowerGate {
    pub(crate) fn new(main: (u32, u32)) -> Option<Self> {
        Some(Self {
            size: lower_size(main)?,
            offer: Offer(Arc::new(())),
            state: State::Idle,
        })
    }

    pub(crate) fn size(&self) -> (u32, u32) {
        self.size
    }

    pub(crate) fn offer(&self) -> Offer {
        self.offer.clone()
    }

    /// Pass current snapshots, including when a control channel closes. Only
    /// open-ended live media subscriptions count, never a catalog read or grant.
    #[must_use]
    pub(crate) fn update(
        &mut self,
        authorized: Option<&Offer>,
        live: Option<&PayloadReaders>,
    ) -> LowerAction {
        let period = live
            .and_then(|readers| readers.period.as_ref())
            .filter(|offer| offer.as_ref() == &self.offer && authorized == Some(&self.offer));
        match (&self.state, period) {
            (State::Idle, None) => LowerAction::Wait,
            (State::Idle, Some(current)) => {
                self.state = State::Active(current.clone());
                LowerAction::Start
            }
            (State::Active(previous), Some(current)) if Arc::ptr_eq(previous, current) => {
                LowerAction::Keep
            }
            (State::Active(_), _) | (State::Retired, _) => {
                self.state = State::Retired;
                LowerAction::Retire
            }
        }
    }

    pub(crate) fn accepts(&self, offer: &Offer) -> bool {
        matches!(self.state, State::Active(_)) && self.offer == *offer
    }

    /// A late failure must never tear down a successor. A failed or overloaded
    /// encoder is discarded with its pending input, never retried in place.
    pub(crate) fn retire(&mut self, offer: &Offer) -> bool {
        if self.offer != *offer || matches!(self.state, State::Retired) {
            return false;
        }
        self.state = State::Retired;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{LowerAction::*, *};

    #[test]
    fn the_main_output_sets_the_ceiling_in_both_orientations() {
        let source = (3840, 2160);
        let main = fit_size(source, (1920, 1080)).unwrap();
        assert_eq!(main, (1920, 1080));
        assert_eq!(lower_size(main), Some((1280, 720)));
        let limited = fit_size(source, (1280, 720)).unwrap();
        assert_eq!(limited, (1280, 720));
        assert!(LowerGate::new(limited).is_none());
        assert_eq!(lower_size((1080, 1920)), Some((720, 1280)));
        assert_eq!(lower_size((1728, 1080)), Some((1152, 720)));
        assert_eq!(lower_size((1920, 810)), Some((1280, 540)));
        assert_eq!(lower_size((1000, 1000)), Some((720, 720)));
        assert_eq!(lower_size((1366, 768)), Some((1280, 718)));
        assert_eq!(lower_size((720, 1280)), None);
        assert_eq!(lower_size((1024, 575)), None);
        assert_eq!(lower_size((u32::MAX, u32::MAX)), Some((720, 720)));
        assert_eq!(lower_size((0, 1080)), None);
        assert_eq!(lower_size((u32::MAX, 2)), None);
    }

    fn watching(offer: &Offer) -> PayloadReaders {
        let mut readers = PayloadReaders::default();
        assert!(readers.set(Some(offer.clone())));
        readers
    }

    #[test]
    fn continuous_readers_share_one_attempt_but_a_gap_always_ends_it() {
        let mut gate = LowerGate::new((1920, 1080)).unwrap();
        let offer = gate.offer();
        let mut readers = watching(&offer);
        assert_eq!(gate.update(Some(&offer), Some(&readers)), Start);
        assert!(!readers.set(Some(offer.clone())));
        assert_eq!(gate.update(Some(&offer), Some(&readers)), Keep);
        assert!(readers.set(None));
        assert!(readers.set(Some(offer.clone())));
        assert_eq!(gate.update(Some(&offer), Some(&readers)), Retire);
        assert!(!gate.accepts(&offer));
    }

    #[test]
    fn only_matching_permission_and_live_demand_can_start_once() {
        let mut gate = LowerGate::new((1920, 1080)).unwrap();
        let offer = gate.offer();
        let other = LowerGate::new((1920, 1080)).unwrap().offer();
        let readers = watching(&offer);
        assert_eq!(gate.size(), (1280, 720));
        assert_eq!(gate.update(None, Some(&readers)), Wait);
        assert_eq!(gate.update(Some(&offer), None), Wait);
        assert_eq!(gate.update(Some(&other), Some(&readers)), Wait);
        assert_eq!(gate.update(Some(&offer), Some(&watching(&other))), Wait);
        assert!(!gate.accepts(&offer));
        assert_eq!(gate.update(Some(&offer), Some(&readers)), Start);
        assert_eq!(gate.update(Some(&offer), Some(&readers)), Keep);
        assert!(gate.accepts(&offer));
        assert_eq!(gate.update(Some(&offer), None), Retire);
        assert!(!gate.accepts(&offer));
        assert_eq!(gate.update(Some(&offer), Some(&readers)), Retire);
    }

    #[test]
    fn revocation_and_late_errors_cannot_cross_reentry() {
        let mut old = LowerGate::new((1920, 1080)).unwrap();
        let previous = old.offer();
        let old_readers = watching(&previous);
        assert_eq!(old.update(Some(&previous), Some(&old_readers)), Start);
        assert_eq!(old.update(None, Some(&old_readers)), Retire);
        let mut next = LowerGate::new((1920, 1080)).unwrap();
        let offer = next.offer();
        let readers = watching(&offer);
        assert_eq!(next.update(Some(&previous), Some(&old_readers)), Wait);
        assert_eq!(next.update(Some(&offer), Some(&readers)), Start);
        assert!(!next.accepts(&previous));
        assert!(!next.retire(&previous));
        assert!(next.accepts(&offer));
        assert!(next.retire(&offer));
        assert!(!next.accepts(&offer));
        assert_eq!(next.update(Some(&offer), Some(&readers)), Retire);
    }
}
