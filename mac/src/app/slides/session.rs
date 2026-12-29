//! One rehearsal owns its page histories. Delayed edits are scoped to a single
//! visit, even when navigating back to the same physical page.
use std::collections::BTreeMap;
use std::sync::Arc;

/// Normalized bounds in the visible page, with the origin at the top left.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Bounds([f32; 4]);

impl Bounds {
    pub(super) fn new([left, top, right, bottom]: [f32; 4]) -> Option<Self> {
        (0.0 <= left && left < right && right <= 1.0 && 0.0 <= top && top < bottom && bottom <= 1.0)
            .then_some(Self([left, top, right, bottom]))
    }

    pub(super) fn union(self, other: Self) -> Self {
        let [l, t, r, b] = self.0;
        let [x, y, u, v] = other.0;
        Self([l.min(x), t.min(y), r.max(u), b.max(v)])
    }

    pub(super) fn bounds(self) -> [f32; 4] {
        self.0
    }
}

#[derive(Clone)]
pub(super) enum Mark {
    Circle(Bounds),
    Highlight(Vec<Bounds>),
}

pub(super) enum Edit {
    Add(Mark),
    Clear,
}

#[derive(Default)]
struct History {
    edits: Vec<Edit>,
    cursor: usize,
}

pub(super) struct Visit(Arc<()>);

pub(super) struct Session {
    page: usize,
    visit: Arc<()>,
    pub(super) revision: u64,
    pages: BTreeMap<usize, History>,
}

impl Session {
    pub(super) fn new(page: usize) -> Self {
        Self {
            page,
            visit: Arc::new(()),
            revision: 0,
            pages: BTreeMap::new(),
        }
    }

    pub(super) fn display(&mut self, page: usize) {
        self.revision += 1;
        self.page = page;
        self.invalidate();
    }

    // Invalidate before waiting for a new raster, including a cancelled page turn.
    pub(super) fn invalidate(&mut self) {
        self.visit = Arc::new(());
    }

    pub(super) fn visit(&self) -> Visit {
        Visit(self.visit.clone())
    }

    pub(super) fn current(&self, visit: &Visit) -> bool {
        Arc::ptr_eq(&self.visit, &visit.0)
    }

    pub(super) fn visible(&self) -> impl Iterator<Item = &Mark> + '_ {
        let edits = self
            .pages
            .get(&self.page)
            .map_or(&[][..], |history| &history.edits[..history.cursor]);
        edits.iter().rev().map_while(|edit| match edit {
            Edit::Add(mark) => Some(mark),
            Edit::Clear => None,
        })
    }

    pub(super) fn apply(&mut self, visit: Visit, edit: Edit) -> bool {
        if !self.current(&visit) {
            return false;
        }
        if matches!(edit, Edit::Clear) {
            // A clear also cancels work in flight on an otherwise blank page.
            self.invalidate();
            if self.visible().next().is_none() {
                return false;
            }
        }
        let history = self.pages.entry(self.page).or_default();
        history.edits.truncate(history.cursor);
        history.edits.push(edit);
        self.revision += 1;
        history.cursor += 1;
        true
    }

    pub(super) fn can_undo(&self) -> bool {
        self.pages.get(&self.page).is_some_and(|h| h.cursor > 0)
    }

    pub(super) fn can_redo(&self) -> bool {
        self.pages
            .get(&self.page)
            .is_some_and(|h| h.cursor < h.edits.len())
    }

    pub(super) fn undo(&mut self) {
        if let Some(h) = self.pages.get_mut(&self.page)
            && h.cursor > 0
        {
            self.revision += 1;
            h.cursor -= 1;
            self.invalidate();
        }
    }

    pub(super) fn redo(&mut self) {
        if let Some(h) = self.pages.get_mut(&self.page)
            && h.cursor < h.edits.len()
        {
            self.revision += 1;
            h.cursor += 1;
            self.invalidate();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mark() -> Edit {
        Edit::Add(Mark::Circle(Bounds::new([0.1, 0.2, 0.4, 0.5]).unwrap()))
    }

    #[test]
    fn rejects_outside_inverted_empty_and_non_finite_bounds() {
        for bounds in [
            [-0.1, 0., 1., 1.],
            [0., 0., 1., 1.1],
            [0.4, 0., 0.2, 1.],
            [0., 0.2, 1., 0.2],
            [0., f32::NAN, 1., 1.],
            [0., 0., f32::INFINITY, 1.],
        ] {
            assert!(Bounds::new(bounds).is_none());
        }
        assert_eq!(
            Bounds::new([0., 0., 1., 1.]).unwrap().bounds(),
            [0., 0., 1., 1.]
        );
    }

    #[test]
    fn revisit_restores_edits_but_never_accepts_a_previous_visit() {
        let mut session = Session::new(8);
        let previous = session.visit();
        assert!(session.apply(session.visit(), mark()));
        session.display(9);
        assert_eq!(session.visible().count(), 0);
        assert!(!session.can_undo());
        session.display(8);
        assert!(!session.apply(previous, mark()));
        assert_eq!(session.visible().count(), 1);
        let pending = session.visit();
        session.invalidate();
        assert!(!session.apply(pending, Edit::Clear));
        let mut next = Session::new(8);
        assert!(!next.apply(session.visit(), mark()));
    }

    #[test]
    fn independent_additions_survive_but_clear_dominates_delayed_work() {
        let mut s = Session::new(1);
        let first = s.visit();
        let second = s.visit();
        assert!(s.apply(second, mark()));
        assert!(s.apply(first, mark()));
        let pending = s.visit();
        assert!(s.apply(s.visit(), Edit::Clear));
        assert!(!s.apply(pending, mark()));
        s.display(2);
        s.display(1);
        assert_eq!(s.visible().count(), 0);
        s.undo();
        assert_eq!(s.visible().count(), 2);
        let pending = s.visit();
        s.redo();
        assert!(!s.apply(pending, mark()));
        assert_eq!(s.visible().count(), 0);
        s.undo();
        assert!(s.apply(s.visit(), mark()));
        assert!(!s.can_redo());
    }

    #[test]
    fn even_a_clear_on_a_blank_page_cancels_pending_edits() {
        let mut s = Session::new(1);
        let pending = s.visit();
        assert!(!s.apply(s.visit(), Edit::Clear));
        assert!(!s.can_undo());
        assert!(!s.apply(pending, mark()));
    }
}
