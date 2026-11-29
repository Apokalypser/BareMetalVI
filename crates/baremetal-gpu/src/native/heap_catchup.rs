//! `BAREMETAL_HEAP_CATCHUP` (experiment, off by default, #14): before each submission, mirrors
//! again the resource-heap entries whose record the title rewrote with plain stores into a view.
//! A bound table's entries are checked at the draws that bind them; an entry a program loads
//! from the heap by index is not, so without this it keeps its old view on the GPU.
//!
//! - `1`: every entry of every resource heap is compared with what was mirrored (the full scan
//!   of debug30157's experiment: 5-7 ms a submission at the cell window).
//! - `pages`: only the entries in pages the title wrote since the last submission. The heaps'
//!   pages are kept read-only by `baremetal_platform::watch` (the write watch of
//!   `BAREMETAL_TRACE_DESCRIPTORS=sites`); the first store into a page faults, reopens it and
//!   marks it written, and each submission takes the written pages and closes them again. A
//!   heap whose range changed, whose mappings the title changed, or that the watch cannot hold
//!   (more than its 64 ranges) is compared whole that submission.
//!
//! Entries whose record now is no view (cleared) keep what they showed, as with the full scan.
//! An entry whose mirror is put off or fails is checked again once the resources or the mappings
//! change, until it is mirrored (at most `RETRY` held).
//!
//! shortcut: a system call writing into a watched page fails instead of faulting (`read` into
//! descriptor records), and an AVX2 masked store that crosses into a watched page may hang
//! Rosetta (`watch::fault_tracking` in the Wine host); neither was seen with the sites trace,
//! which keeps the same pages read-only. Make it the default only after runs show neither.

use super::*;

/// The entries of failed or put-off mirrors checked again, at most.
const RETRY: usize = 1 << 16;

#[derive(Default)]
pub(super) struct CatchUp {
    /// The ranges the watch holds for this, and the mapping generation they were compared at.
    watched: Vec<(usize, usize)>,
    generation: u64,
    /// Entries (heap start, index) whose mirror did not take, and the resource epoch and
    /// mapping generation it failed under: tried again only once either changes.
    retry: Vec<(u64, usize)>,
    retry_at: (u64, u64),
    stats: Stats,
}

#[derive(Default)]
struct Stats {
    since: Option<std::time::Instant>,
    submissions: u64,
    checked: u64,
    mirrored: u64,
    pages: u64,
    whole: u64,
    micros: u64,
    max_micros: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Off,
    Full,
    Pages,
}

fn mode() -> Mode {
    static MODE: std::sync::OnceLock<Mode> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("BAREMETAL_HEAP_CATCHUP").as_deref() {
        Ok("pages") => Mode::Pages,
        Ok("0") | Err(_) => Mode::Off,
        Ok(_) => Mode::Full,
    })
}

/// The indices of the entries (`step` bytes each, from `start` to `end`) that begin in `pages`
/// (sorted first bytes of pages of `page` bytes).
pub(super) fn entries_in(pages: &[usize], page: usize, (start, end): (usize, usize), step: usize) -> Vec<usize> {
    let pages = &pages[pages.partition_point(|&p| p + page <= start)..];
    pages
        .iter()
        .take_while(|&&p| p < end)
        .flat_map(|&p| p.saturating_sub(start).div_ceil(step)..((p + page).min(end) - start).div_ceil(step))
        .collect()
}

impl<B: DescriptorBackend> NativeHost<B> {
    /// The catch-up of a submission, before it prepares its commands (see the module).
    pub(super) fn catch_up_heaps(&self) {
        let mode = mode();
        if mode == Mode::Off {
            return;
        }
        let started = std::time::Instant::now();
        let heaps: Vec<Rc<NativeHeap<B>>> =
            self.heaps.borrow().iter().filter(|h| h.kind == HeapKind::Resource).cloned().collect();
        let range = |h: &NativeHeap<B>| (h.start as usize, (h.start + h.count as u64 * Self::step(h.kind)) as usize);
        // Per heap: compared whole, or the written pages' entries.
        let mut whole = vec![mode == Mode::Full; heaps.len()];
        let mut pages: Vec<usize> = Vec::new();
        let page = baremetal_platform::mem::page_size();
        if mode == Mode::Pages {
            let mut c = self.catchup.borrow_mut();
            let ranges: Vec<(usize, usize)> =
                heaps.iter().take(baremetal_platform::watch::RANGES).map(|h| range(h)).collect();
            let generation = self.memory.generation();
            let remapped = if c.watched != ranges {
                None
            } else if c.generation != generation {
                self.memory.changed_since(c.generation)
            } else {
                Some(Vec::new())
            };
            for (i, h) in heaps.iter().enumerate() {
                let (s, e) = range(h);
                whole[i] = i >= ranges.len()
                    || remapped.as_ref().is_none_or(|r| r.iter().any(|&(a, b)| a < e && s < b));
            }
            // Closed before anything is read: a store from here on is in the next take.
            if whole.iter().any(|w| *w) {
                baremetal_platform::watch::watch(&ranges);
            }
            pages = baremetal_platform::watch::take_written(&ranges);
            c.watched = ranges;
            c.generation = generation;
        }
        let now = (self.resources_epoch.get(), self.memory.generation());
        let retry = {
            let c = self.catchup.borrow();
            if c.retry_at == now && mode == Mode::Pages { Vec::new() } else { c.retry.clone() }
        };
        let kept = retry.is_empty();
        let (mut checked, mut mirrored, mut again) = (0u64, 0u64, Vec::new());
        for (i, h) in heaps.iter().enumerate() {
            if !self.records_readable(h) {
                // Read through the kernel it would cost what the full scan does: left as it is.
                continue;
            }
            let step = Self::step(h.kind) as usize;
            let mut indices: Vec<usize> = if whole[i] {
                (0..h.count).collect()
            } else {
                entries_in(&pages, page, range(h), step)
            };
            if !whole[i] {
                indices.extend(retry.iter().filter(|r| r.0 == h.start).map(|r| r.1));
                indices.sort_unstable();
                indices.dedup();
            }
            let (c, m, failed) = self.catch_up(h, &indices);
            checked += c;
            mirrored += m;
            again.extend(failed.into_iter().map(|index| (h.start, index)));
        }
        let mut c = self.catchup.borrow_mut();
        if kept {
            // Nothing they wait for changed: those not tried keep waiting.
            again.extend(c.retry.iter().copied());
            again.sort_unstable();
            again.dedup();
        }
        again.truncate(RETRY);
        let retried = again.len();
        c.retry = again;
        c.retry_at = (self.resources_epoch.get(), self.memory.generation());
        let s = &mut c.stats;
        let micros = started.elapsed().as_micros() as u64;
        s.submissions += 1;
        s.checked += checked;
        s.mirrored += mirrored;
        s.pages += pages.len() as u64;
        s.whole += whole.iter().filter(|w| **w).count() as u64;
        s.micros += micros;
        s.max_micros = s.max_micros.max(micros);
        let since = *s.since.get_or_insert_with(std::time::Instant::now);
        if since.elapsed() >= std::time::Duration::from_secs(2) {
            tracing::info!(
                mode = if mode == Mode::Pages { "pages" } else { "full" },
                frame = crate::frame::current(),
                submissions = s.submissions,
                checked = s.checked,
                mirrored = s.mirrored,
                pages = s.pages,
                whole = s.whole,
                retry = retried,
                ms = s.micros as f64 / 1000.0,
                ms_per_submission = s.micros as f64 / 1000.0 / s.submissions as f64,
                max_ms = s.max_micros as f64 / 1000.0,
                "heap catch-up"
            );
            c.stats = Stats { since: Some(std::time::Instant::now()), ..Stats::default() };
        }
    }

    /// Mirrors again the entries `indices` (sorted) of `h`, a heap whose records are readable,
    /// whose record differs from the one mirrored and is a view: the entries compared, those
    /// mirrored, and those whose mirror did not take.
    pub(super) fn catch_up(&self, h: &NativeHeap<B>, indices: &[usize]) -> (u64, u64, Vec<usize>) {
        let step = Self::step(h.kind);
        let changed: Vec<usize> = {
            let stamps = h.mirrored.borrow();
            let mut stamps = stamps.cursor();
            indices
                .iter()
                .copied()
                .filter(|&index| {
                    // SAFETY: the caller's: the heap's whole range is readable, `index` inside it.
                    let record = unsafe { record_loaded(h.start + index as u64 * step) };
                    match stamps.get(index) {
                        Some(stamp) => !same_record(&stamp.record, &record),
                        None => !same_record(&record, &[0; 12]),
                    }
                })
                .collect()
        };
        let (mut mirrored, mut failed) = (0, Vec::new());
        for index in changed {
            let handle = h.start + index as u64 * step;
            // SAFETY: as above.
            if crate::descriptor::view_record(unsafe { record_loaded(handle) }).is_none() {
                continue;
            }
            match self.mirror(handle) {
                Ok(true) => mirrored += 1,
                _ => failed.push(index),
            }
        }
        (indices.len() as u64, mirrored, failed)
    }
}
