//! `BAREMETAL_TRACE_WRITE_LOG=1` (off by default; #14): which host-performed writes last reached
//! each 64 KiB page of title memory. DirectStorage's writes (at every title address their pages
//! show, and plain-address destinations) and the GPU's buffer fills and copies (title ranges, as
//! the host prepares them) are kept, at most [`PER_PAGE`] a page, with the frame. The pass trace
//! asks [`around`] for a buffer view that reads all zeros, so a range left unwritten, or written
//! with zeros, says what wrote it last. Writes the title makes with its own stores are not seen.

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, OnceLock};

const PAGE: u64 = 1 << 16;
/// Writes kept per page.
const PER_PAGE: usize = 4;

/// (kind, frame, start, length) of one write.
type Write = (&'static str, u64, u64, u64);

static LOG: Mutex<Option<HashMap<u64, VecDeque<Write>>>> = Mutex::new(None);

/// Writes into physical pages by their (pool, page) key, whatever address shows them now:
/// (kind, frame).
/// A physical page's key: (pool, page index).
type PageKey = (usize, usize);
type PageWrites = HashMap<PageKey, VecDeque<(&'static str, u64)>>;
static PAGES: Mutex<Option<PageWrites>> = Mutex::new(None);

/// The (pool, page) key a title address shows, set by the runtime (`xmem_physical::slice_key_at`).
static KEY_AT: OnceLock<fn(usize) -> Option<PageKey>> = OnceLock::new();

/// The other title addresses showing the pages of a range: (page address, other address),
/// set by the runtime (`xmem_physical::aliases`).
type AliasLookup = fn(usize, usize, &mut Vec<(usize, usize)>);
static ALIASES: OnceLock<AliasLookup> = OnceLock::new();

/// Sets how the other title addresses showing a range's pages are found.
pub fn set_alias_lookup(lookup: AliasLookup) {
    let _ = ALIASES.set(lookup);
}

/// The other title addresses showing the pages of `[at, at + len)` (page address, other address).
pub fn aliases(at: u64, len: u64) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    if let Some(lookup) = ALIASES.get() {
        lookup(at as usize, len as usize, &mut out);
    }
    out.into_iter().map(|(a, b)| (a as u64, b as u64)).collect()
}

static DESCRIBE: OnceLock<fn(usize) -> String> = OnceLock::new();

/// Sets how a title address's view is described (`xmem_physical::describe_view`).
pub fn set_describe(describe: fn(usize) -> String) {
    let _ = DESCRIBE.set(describe);
}

/// The view showing title address `at`, who made it and its pool, as text.
pub fn describe(at: u64) -> String {
    DESCRIBE.get().map_or_else(String::new, |d| d(at as usize))
}

/// Sets how a title address is turned into the physical page it shows.
pub fn set_page_key_lookup(lookup: fn(usize) -> Option<(usize, usize)>) {
    let _ = KEY_AT.set(lookup);
}

/// Notes a write into the physical page `key`, mapped anywhere or nowhere yet.
pub fn note_page(kind: &'static str, key: (usize, usize)) {
    if !on() {
        return;
    }
    count(kind, PAGE);
    let frame = crate::frame::current();
    let mut pages = PAGES.lock().unwrap_or_else(|e| e.into_inner());
    let q = pages.get_or_insert_with(HashMap::new).entry(key).or_default();
    if q.len() == PER_PAGE {
        q.pop_front();
    }
    q.push_back((kind, frame));
}

/// The frame now (for the runtime's notes).
pub fn frame() -> u64 {
    crate::frame::current()
}

/// Whether `BAREMETAL_TRACE_WRITE_LOG` is set.
pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("BAREMETAL_TRACE_WRITE_LOG").is_ok_and(|v| !v.is_empty() && v != "0"))
}

/// Writes noted so far by kind (count, bytes), logged at every power-of-two count of all of them,
/// so a run shows which paths the log sees at all.
fn count(kind: &'static str, len: u64) {
    static COUNTS: Mutex<Vec<(&'static str, u64, u64)>> = Mutex::new(Vec::new());
    let mut counts = COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    match counts.iter_mut().find(|c| c.0 == kind) {
        Some(c) => {
            c.1 += 1;
            c.2 += len;
        }
        None => counts.push((kind, 1, len)),
    }
    let total: u64 = counts.iter().map(|c| c.1).sum();
    if total.is_power_of_two() && total >= 64 {
        tracing::info!(total, by_kind = ?*counts, frame = crate::frame::current(), "write log: writes noted so far (kind, count, bytes)");
    }
}

/// The last `DETAILS` writes noted with a description (DirectStorage requests): title address,
/// length, frame, text.
const DETAILS: usize = 1 << 17;
type Detail = (u64, u64, u64, String);
static DETAIL_LOG: Mutex<std::collections::VecDeque<Detail>> = Mutex::new(std::collections::VecDeque::new());

/// Notes a write of `len` bytes at title address `at` with a description of what wrote it.
pub fn note_detail(kind: &'static str, at: u64, len: u64, detail: String) {
    if !on() || at == 0 || len == 0 {
        return;
    }
    note(kind, at, len);
    let frame = crate::frame::current();
    let mut log = DETAIL_LOG.lock().unwrap_or_else(|e| e.into_inner());
    if log.len() == DETAILS {
        log.pop_front();
    }
    log.push_back((at, len, frame, detail));
}

/// The described writes that overlap `[at, at + len)`, newest last (at most 4).
pub fn details(at: u64, len: u64) -> Vec<String> {
    if !on() || len == 0 {
        return Vec::new();
    }
    let log = DETAIL_LOG.lock().unwrap_or_else(|e| e.into_inner());
    let mut out: Vec<String> = log
        .iter()
        .rev()
        .filter(|w| w.0 < at + len && at < w.0 + w.1)
        .take(4)
        .map(|w| format!("f{} {:#x}+{:#x} {}", w.2, w.0, w.1, w.3))
        .collect();
    out.reverse();
    out
}

/// Notes a write of `len` bytes at title address `at`.
pub fn note(kind: &'static str, at: u64, len: u64) {
    if !on() || at == 0 || len == 0 {
        return;
    }
    count(kind, len);
    let frame = crate::frame::current();
    // Also by the physical page each address shows: a write through one title address of a page
    // the title maps at several (an alias) then shows at every one of them in `around`.
    if let Some(key_at) = KEY_AT.get() {
        let (first, last) = (at / PAGE, (at + len - 1) / PAGE);
        if last - first <= 4096 {
            let keys: Vec<(usize, usize)> = (first..=last).filter_map(|p| key_at((p * PAGE).max(at) as usize)).collect();
            if !keys.is_empty() {
                let mut pages = PAGES.lock().unwrap_or_else(|e| e.into_inner());
                let pages = pages.get_or_insert_with(HashMap::new);
                for key in keys {
                    let q = pages.entry(key).or_default();
                    if q.len() == PER_PAGE {
                        q.pop_front();
                    }
                    q.push_back((kind, frame));
                }
            }
        }
    }
    let mut log = LOG.lock().unwrap_or_else(|e| e.into_inner());
    let log = log.get_or_insert_with(HashMap::new);
    let first = at / PAGE;
    let last = (at + len - 1) / PAGE;
    // A very large write (a whole heap cleared) is noted on its first and last pages only.
    let pages: Vec<u64> = if last - first > 4096 { vec![first, last] } else { (first..=last).collect() };
    for page in pages {
        let q = log.entry(page).or_default();
        if q.len() == PER_PAGE {
            q.pop_front();
        }
        q.push_back((kind, frame, at, len));
    }
}

/// The noted writes that overlap `[at, at + len)`, newest last (at most 8), as text.
pub fn around(at: u64, len: u64) -> String {
    if !on() || len == 0 {
        return String::new();
    }
    let log = LOG.lock().unwrap_or_else(|e| e.into_inner());
    let mut found: Vec<Write> = Vec::new();
    let empty = HashMap::new();
    let pages_by_address = log.as_ref().unwrap_or(&empty);
    for page in at / PAGE..=(at + len - 1) / PAGE {
        for &w in pages_by_address.get(&page).into_iter().flatten() {
            if w.2 < at + len && at < w.2 + w.3 && !found.contains(&w) {
                found.push(w);
            }
        }
    }
    drop(log);
    // Writes into the physical pages the range shows now, wherever they were mapped then.
    if let Some(key_at) = KEY_AT.get() {
        let pages = PAGES.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pages) = pages.as_ref() {
            for page in at / PAGE..=(at + len - 1) / PAGE {
                let va = (page * PAGE).max(at);
                if let Some(key) = key_at(va as usize) {
                    for &(kind, frame) in pages.get(&key).into_iter().flatten() {
                        let w = (kind, frame, page * PAGE, PAGE);
                        if !found.contains(&w) {
                            found.push(w);
                        }
                    }
                }
            }
        }
    }
    if found.is_empty() {
        return "none".into();
    }
    found.sort_by_key(|w| w.1);
    let start = found.len().saturating_sub(8);
    found[start..].iter().map(|(k, f, a, n)| format!("{k}@f{f}:{a:#x}+{n:#x}")).collect::<Vec<_>>().join(";")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_are_found_by_overlap_newest_last() {
        // `on()` reads the environment once; the test sets it before the first call.
        // SAFETY: tests in this module run before anything else reads it in this process.
        unsafe { std::env::set_var("BAREMETAL_TRACE_WRITE_LOG", "1") };
        note("dstorage", 0x7000_0000, 0x2_0000);
        note("gpu-fill", 0x7001_8000, 0x1000);
        assert!(around(0x7001_8800, 0x10).contains("gpu-fill"));
        assert!(around(0x7001_8800, 0x10).contains("dstorage"));
        assert_eq!(around(0x7100_0000, 0x10), "none");
    }
}
