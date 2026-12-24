//! Run-wide phase indices. Every phase gets the next index in start order and every event carries
//! the planned phase count, so "phase 37/77" is meaningful.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

use crate::api::PhaseProgress;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventKind {
    Start,
    Item,
    Complete,
}

#[derive(Default)]
struct State {
    last_index: i32,
    plans: BTreeMap<String, usize>,
    by_name: HashMap<String, i32>,
}

/// Hands out phase indices. Planned counts come from independent sources (each track plans its own
/// phases) so a source can replace its estimate with an exact count once it is known.
#[derive(Default)]
pub struct PhaseNumbering(Mutex<State>);

impl PhaseNumbering {
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets what `source` plans to run; replaces any earlier figure from the same source.
    pub fn plan(&self, source: &str, count: usize) {
        self.state().plans.insert(source.to_owned(), count);
    }

    pub fn planned_total(&self) -> usize {
        self.state().plans.values().sum()
    }

    /// Stamps `phase` and `phase_total`. Events already stamped pass through, as do item updates of
    /// a phase that never started. The total never falls below the index in use, so a short plan
    /// shows "n/n" rather than "n/(n-1)".
    pub fn stamp(&self, kind: EventKind, progress: &mut PhaseProgress) {
        if progress.phase_total != 0 {
            return;
        }
        let mut state = self.state();
        let index = match (kind, state.by_name.get(&progress.phase_name).copied()) {
            (EventKind::Start, _) | (EventKind::Complete, None) => {
                state.last_index += 1;
                let index = state.last_index;
                state.by_name.insert(progress.phase_name.clone(), index);
                index
            }
            (_, Some(index)) => index,
            (EventKind::Item, None) => return,
        };
        let planned = i32::try_from(state.plans.values().sum::<usize>()).unwrap_or(i32::MAX);
        progress.phase = index;
        progress.phase_total = planned.max(state.last_index);
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(name: &str) -> PhaseProgress {
        PhaseProgress { phase_name: name.into(), ..Default::default() }
    }

    #[test]
    fn indices_follow_start_order_and_events_share_them() {
        let numbering = PhaseNumbering::new();
        numbering.plan("record", 2);
        numbering.plan("post", 1);
        let (mut a, mut b) = (named("A"), named("B"));
        numbering.stamp(EventKind::Start, &mut a);
        numbering.stamp(EventKind::Start, &mut b);
        let mut item = named("A");
        numbering.stamp(EventKind::Item, &mut item);
        let mut done = named("A");
        numbering.stamp(EventKind::Complete, &mut done);
        assert_eq!((a.phase, b.phase, item.phase, done.phase), (1, 2, 1, 1));
        assert_eq!((a.phase_total, done.phase_total), (3, 3));
    }

    #[test]
    fn total_never_drops_below_the_index_and_replans_replace() {
        let numbering = PhaseNumbering::new();
        numbering.plan("x", 1);
        let mut first = named("one");
        let mut second = named("two");
        numbering.stamp(EventKind::Start, &mut first);
        numbering.stamp(EventKind::Start, &mut second);
        assert_eq!(second.phase_total, 2);
        numbering.plan("x", 5);
        let mut third = named("three");
        numbering.stamp(EventKind::Start, &mut third);
        assert_eq!((third.phase, third.phase_total), (3, 5));
    }

    #[test]
    fn stamped_events_and_orphan_items_pass_through() {
        let numbering = PhaseNumbering::new();
        let mut orphan = named("never started");
        numbering.stamp(EventKind::Item, &mut orphan);
        assert_eq!((orphan.phase, orphan.phase_total), (0, 0));
        let mut stamped = PhaseProgress { phase: 9, phase_total: 12, ..named("A") };
        numbering.stamp(EventKind::Start, &mut stamped);
        assert_eq!((stamped.phase, stamped.phase_total), (9, 12));
    }
}
