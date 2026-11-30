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

/// Whether `BAREMETAL_TRACE_WRITE_LOG` is set.
pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("BAREMETAL_TRACE_WRITE_LOG").is_ok_and(|v| !v.is_empty() && v != "0"))
}

/// Notes a write of `len` bytes at title address `at`.
pub fn note(kind: &'static str, at: u64, len: u64) {
    if !on() || at == 0 || len == 0 {
        return;
    }
    let frame = crate::frame::current();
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
    let Some(log) = log.as_ref() else { return "none".into() };
    let mut found: Vec<Write> = Vec::new();
    for page in at / PAGE..=(at + len - 1) / PAGE {
        for &w in log.get(&page).into_iter().flatten() {
            if w.2 < at + len && at < w.2 + w.3 && !found.contains(&w) {
                found.push(w);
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
