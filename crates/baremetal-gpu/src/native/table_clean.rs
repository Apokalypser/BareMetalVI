//! Clean tables are valid only while preparing one submission. Plain title stores have no
//! notification; the next submission must read the records again, even with unchanged epochs.
//! Entries found clean are kept as ranges, so a table overlapping earlier ones reads only the rest.
use baremetal_core::fast_hash::HashMap;
use std::{cell::{Cell, RefCell, RefMut}, ops::Range};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Dependencies {
    pub memory: u64,
    pub resources: u64,
    pub spans: u64,
}

pub(super) type Table = (u64, *const (), usize, usize); // title address, heap identity, first, end

type Heap = (u64, *const ());

/// The entries of one heap found clean under one set of dependencies: disjoint, merged ranges
/// `(start, end)`, sorted. A mark under other dependencies replaces them (older marks are only
/// dropped). A sorted vector: a submission marks a few hundred ranges a heap at most, where the
/// tree's node walks and the per-mark allocation cost more than a binary search and a short move.
#[derive(Default)]
struct Clean {
    dependencies: Option<Dependencies>,
    ranges: Vec<(usize, usize)>,
    written: Option<HashMap<(usize, usize), Written>>,
}

#[derive(Default)]
pub(super) struct Written {
    pub records: Vec<[u8; 12]>,
    pub keys: Vec<usize>,
    pub written_epoch: u64,
}

#[derive(Default)]
pub(super) struct CleanTables {
    active: Cell<bool>,
    entries: RefCell<HashMap<Heap, Clean>>,
    /// Tables the ordered (batched) path read only in part: the slots it still has to settle.
    partial: RefCell<HashMap<Table, (Dependencies, Range<usize>)>>,
    scratch: RefCell<Vec<(usize, usize)>>,
}

pub(super) struct Preparation<'a>(&'a CleanTables);

impl Drop for Preparation<'_> {
    fn drop(&mut self) {
        self.0.active.set(false);
        self.0.entries.borrow_mut().clear();
        self.0.partial.borrow_mut().clear();
    }
}

impl CleanTables {
    pub fn begin(&self, enabled: bool) -> Preparation<'_> {
        self.entries.borrow_mut().clear();
        self.partial.borrow_mut().clear();
        self.active.set(enabled);
        Preparation(self)
    }

    #[cfg(test)]
    pub fn contains(&self, table: Table, dependencies: Dependencies) -> bool {
        self.gaps(table, dependencies).is_empty()
    }

    /// The parts of `table` not known clean under `dependencies`, in order. Give the vector back
    /// to [`Self::recycle`] when done.
    pub fn gaps(&self, (addr, id, first, end): Table, dependencies: Dependencies) -> Vec<(usize, usize)> {
        let mut gaps = std::mem::take(&mut *self.scratch.borrow_mut());
        gaps.clear();
        if first >= end {
            return gaps;
        }
        let entries = self.entries.borrow();
        let clean = entries.get(&(addr, id)).filter(|c| self.active.get() && c.dependencies == Some(dependencies));
        let Some(clean) = clean else {
            gaps.push((first, end));
            return gaps;
        };
        let mut from = first;
        // The range starting at or before `first` may reach into the table; then those after it.
        let at = clean.ranges.partition_point(|&(a, _)| a <= first).saturating_sub(1);
        for &(a, b) in &clean.ranges[at..] {
            if from >= end || a >= end {
                break;
            }
            if a > from {
                gaps.push((from, a.min(end)));
            }
            from = from.max(b);
        }
        if from < end {
            gaps.push((from, end));
        }
        gaps
    }

    pub fn recycle(&self, gaps: Vec<(usize, usize)>) {
        *self.scratch.borrow_mut() = gaps;
    }

    pub fn mark(&self, (addr, id, first, end): Table, dependencies: Dependencies) {
        if !self.active.get() || first >= end {
            return;
        }
        self.partial.borrow_mut().remove(&(addr, id, first, end));
        let mut entries = self.entries.borrow_mut();
        let clean = entries.entry((addr, id)).or_default();
        if clean.dependencies != Some(dependencies) {
            clean.ranges.clear();
            clean.written = None;
            clean.dependencies = Some(dependencies);
        }
        // Merge every range that overlaps or touches [first, end): disjoint and sorted, their ends
        // are sorted too.
        let ranges = &mut clean.ranges;
        let lo = ranges.partition_point(|&(_, e)| e < first);
        let hi = ranges.partition_point(|&(s, _)| s <= end);
        if lo < hi {
            let merged = (first.min(ranges[lo].0), end.max(ranges[hi - 1].1));
            ranges[lo] = merged;
            ranges.drain(lo + 1..hi);
        } else {
            ranges.insert(lo, (first, end));
        }
    }

    pub fn written(
        &self,
        (addr, id, first, end): Table,
        dependencies: Dependencies,
    ) -> Option<RefMut<'_, Written>> {
        if !self.active.get() {
            return None;
        }
        RefMut::filter_map(self.entries.borrow_mut(), |entries| {
            let clean = entries.get_mut(&(addr, id))?;
            if clean.dependencies != Some(dependencies)
                || !clean.ranges[..clean.ranges.partition_point(|&(s, _)| s <= first)]
                    .last()
                    .is_some_and(|&(_, e)| e >= end)
            {
                return None;
            }
            Some(clean.written.get_or_insert_with(HashMap::default).entry((first, end)).or_default())
        }).ok()
    }

    /// Takes `table` out of the clean ranges and notes the `ordered` slots the batched path settled.
    pub fn mark_partial(&self, table: Table, dependencies: Dependencies, ordered: Range<usize>) {
        if !self.active.get() {
            return;
        }
        let (addr, id, first, end) = table;
        if let Some(clean) = self.entries.borrow_mut().get_mut(&(addr, id)) {
            Self::cut(clean, first, end);
        }
        self.partial.borrow_mut().insert(table, (dependencies, ordered));
    }

    pub fn ordered_slots(&self, table: Table, dependencies: Dependencies) -> Option<Range<usize>> {
        match self.partial.borrow().get(&table) {
            Some((saved, ordered)) if self.active.get() && *saved == dependencies => Some(ordered.clone()),
            _ => None,
        }
    }

    pub fn invalidate(&self, heap: u64, first: usize, end: usize) {
        if !self.active.get() {
            return;
        }
        for (&(addr, _), clean) in self.entries.borrow_mut().iter_mut() {
            if addr == heap {
                Self::cut(clean, first, end);
            }
        }
        self.partial.borrow_mut().retain(|&(h, _, a, b), _| h != heap || end <= a || b <= first);
    }

    fn cut(clean: &mut Clean, first: usize, end: usize) {
        if let Some(written) = &mut clean.written {
            written.retain(|&(a, b), _| end <= a || b <= first);
        }
        let ranges = &mut clean.ranges;
        let lo = ranges.partition_point(|&(_, e)| e <= first);
        let hi = ranges.partition_point(|&(s, _)| s < end);
        if lo >= hi {
            return;
        }
        let (s, e) = (ranges[lo].0, ranges[hi - 1].1);
        let keep = [(s < first).then_some((s, first)), (end < e).then_some((end, e))];
        ranges.splice(lo..hi, keep.into_iter().flatten());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn boundaries_dependencies_and_overlapping_writes() {
        let clean = CleanTables::default();
        let deps = Dependencies { memory: 1, resources: 2, spans: 3 };
        let heap = std::ptr::dangling::<()>();
        let table = (100, heap, 4, 16);
        clean.mark(table, deps);
        assert!(!clean.contains(table, deps));
        {
            let _scope = clean.begin(true);
            clean.mark(table, deps);
            assert!(clean.contains(table, deps));
            assert!(!clean.contains((100, heap, 4, 17), deps));
            assert!(!clean.contains((101, heap, 4, 16), deps));
            assert!(!clean.contains((100, std::ptr::null(), 4, 16), deps));
            for changed in [Dependencies { memory: 2, ..deps }, Dependencies { resources: 3, ..deps }, Dependencies { spans: 4, ..deps }] {
                assert!(!clean.contains(table, changed));
            }
            for range in [(100, 0, 4), (100, 16, 20), (101, 4, 16)] {
                clean.invalidate(range.0, range.1, range.2);
                assert!(clean.contains(table, deps));
            }
            for range in [(3, 5), (15, 17), (5, 6), (0, 20)] {
                clean.mark(table, deps);
                clean.invalidate(100, range.0, range.1);
                assert!(!clean.contains(table, deps));
            }
            clean.mark(table, deps);
            clean.mark_partial(table, deps, 2..3);
            assert!(!clean.contains(table, deps));
            assert_eq!(clean.ordered_slots(table, deps), Some(2..3));
            assert_eq!(clean.ordered_slots(table, Dependencies { memory: 2, ..deps }), None);
            clean.invalidate(100, 8, 9);
            assert_eq!(clean.ordered_slots(table, deps), None);
            clean.mark(table, deps);
        }
        assert!(!clean.contains(table, deps));
        let _scope = clean.begin(true);
        assert!(!clean.contains(table, deps));
    }

    #[test]
    fn overlapping_tables_leave_only_the_unread_part() {
        let clean = CleanTables::default();
        let deps = Dependencies { memory: 1, resources: 2, spans: 3 };
        let _scope = clean.begin(true);
        let h = std::ptr::dangling::<()>();
        assert_eq!(clean.gaps((7, h, 10, 26), deps), [(10, 26)]);
        clean.mark((7, h, 10, 26), deps);
        assert_eq!(clean.gaps((7, h, 14, 30), deps), [(26, 30)]);
        assert_eq!(clean.gaps((7, h, 4, 12), deps), [(4, 10)]);
        assert_eq!(clean.gaps((7, h, 4, 40), deps), [(4, 10), (26, 40)]);
        assert!(clean.gaps((7, h, 12, 20), deps).is_empty());
        assert_eq!(clean.gaps((8, h, 12, 20), deps), [(12, 20)]);
        clean.mark((7, h, 30, 40), deps);
        clean.mark((7, h, 26, 30), deps);
        assert!(clean.gaps((7, h, 10, 40), deps).is_empty());
        clean.invalidate(7, 20, 22);
        assert_eq!(clean.gaps((7, h, 10, 40), deps), [(20, 22)]);
        assert!(clean.gaps((7, h, 10, 20), deps).is_empty() && clean.gaps((7, h, 22, 40), deps).is_empty());
        let other = Dependencies { spans: 4, ..deps };
        assert_eq!(clean.gaps((7, h, 10, 12), other), [(10, 12)]);
        clean.mark((7, h, 10, 12), other);
        assert_eq!(clean.gaps((7, h, 10, 40), deps), [(10, 40)], "marks under other dependencies replace the old");
    }

    /// The sorted ranges against a plain per-entry model, over many random marks and cuts.
    #[test]
    fn ranges_match_a_per_entry_model() {
        let deps = Dependencies { memory: 1, resources: 1, spans: 1 };
        let h = std::ptr::dangling::<()>();
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n) as usize
        };
        for _ in 0..200 {
            let clean = CleanTables::default();
            let _scope = clean.begin(true);
            let mut model = [false; 96];
            for _ in 0..40 {
                let (a, len) = (next(90), 1 + next(12));
                let b = (a + len).min(96);
                if next(3) == 0 {
                    clean.invalidate(7, a, b);
                    model[a..b].iter_mut().for_each(|m| *m = false);
                } else {
                    clean.mark((7, h, a, b), deps);
                    model[a..b].iter_mut().for_each(|m| *m = true);
                }
                let qa = next(90);
                let qb = (qa + 1 + next(20)).min(96);
                let mut want = Vec::new();
                let mut i = qa;
                while i < qb {
                    if model[i] {
                        i += 1;
                        continue;
                    }
                    let s = i;
                    while i < qb && !model[i] {
                        i += 1;
                    }
                    want.push((s, i));
                }
                assert_eq!(clean.gaps((7, h, qa, qb), deps), want, "gaps of {qa}..{qb}");
                if let Some(c) = clean.entries.borrow().get(&(7, h)) {
                    assert!(c.ranges.windows(2).all(|w| w[0].1 < w[1].0), "disjoint, merged: {:?}", c.ranges);
                }
            }
        }
    }

    #[test]
    fn disabled_never_skips() {
        let clean = CleanTables::default();
        let _scope = clean.begin(false);
        let deps = Dependencies { memory: 1, resources: 1, spans: 1 };
        let h = std::ptr::dangling::<()>();
        clean.mark((1, h, 0, 16), deps);
        assert!(!clean.contains((1, h, 0, 16), deps));
    }
}
