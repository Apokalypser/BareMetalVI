//! `BAREMETAL_STALE_SAMPLER_PROBE=1`: reads back the stale sampler probe's counters. Diagnostic
//! only: with the switch on, programs that read a sampler's words as data through a join run with a
//! **guessed** word (0) along the edge that brings it, so the picture is not to be trusted.
//!
//! Each counted join has a slot of four dwords in the lock-word buffer (`baremetal_shader::emit`,
//! "Stale sampler probe"): the program's tag, the join's site word, the lanes that ran the join and
//! the lanes that came along the guessed edge. Every [`EVERY`] presents the host reads the slots,
//! adds what each counter grew by (modulo 2^32) to its totals, writes them all to
//! `stale-sampler-probe.tsv` in the build's cache folder and logs a one-line summary; every
//! [`TABLE_EVERY`] presents it also logs each slot that ran. Slots are named by the container whose
//! program has the tag ([`note`], as the run translates).

use std::collections::HashMap;
use std::sync::Mutex;

/// Presents between two reads of the slots.
pub(crate) const EVERY: u64 = 30;
/// Presents between two logs of the whole table.
pub(crate) const TABLE_EVERY: u64 = 600;

/// Program tags and the containers that have them.
static NAMES: Mutex<Option<HashMap<u32, String>>> = Mutex::new(None);

/// Notes the names of `container`'s programs for the slots, when the probe is on.
pub(crate) fn note(container: &[u8]) {
    if !baremetal_shader::emit::stale_sampler_probe() {
        return;
    }
    let name = blake3::hash(container).to_hex()[..16].to_string();
    let mut names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    let names = names.get_or_insert_with(HashMap::new);
    for tag in baremetal_shader::emit::stale_probe_tags(container) {
        names.insert(tag, name.clone());
    }
}

fn name_of(tag: u32) -> String {
    let names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    names.as_ref().and_then(|n| n.get(&tag).cloned()).unwrap_or_else(|| format!("tag {tag:08x}"))
}

/// One slot's totals.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Slot {
    pub tag: u32,
    pub site: u32,
    /// The counters as last read.
    last: [u32; 2],
    /// Lanes that ran the join.
    pub ran: u64,
    /// Lanes that came along the guessed edge.
    pub guessed: u64,
    /// Another join wrote the slot's name since it was first read: the counts are mixed.
    pub shared: bool,
}

/// The slots' totals over the run.
#[derive(Debug, Default)]
pub(crate) struct Tally {
    pub slots: Vec<Slot>,
}

impl Tally {
    /// Takes one read of the slots (four dwords each).
    pub(crate) fn take(&mut self, words: &[u32]) {
        let n = words.len() / 4;
        self.slots.resize(n.max(self.slots.len()), Slot::default());
        for (slot, w) in self.slots.iter_mut().zip(words.chunks_exact(4)) {
            let (tag, site, ran, guessed) = (w[0], w[1], w[2], w[3]);
            if (tag, site) != (slot.tag, slot.site) {
                slot.shared |= slot.tag != 0 || slot.site != 0;
                (slot.tag, slot.site) = (tag, site);
            }
            slot.ran += u64::from(ran.wrapping_sub(slot.last[0]));
            slot.guessed += u64::from(guessed.wrapping_sub(slot.last[1]));
            slot.last = [ran, guessed];
        }
    }

    /// The slots that ran, most guessed lanes first.
    pub(crate) fn ran(&self) -> Vec<&Slot> {
        let mut ran: Vec<&Slot> = self.slots.iter().filter(|s| s.ran > 0 || s.guessed > 0).collect();
        ran.sort_by(|a, b| b.guessed.cmp(&a.guessed).then(b.ran.cmp(&a.ran)));
        ran
    }
}

/// A site word's fields: the join block's offset, the sampler dword (7: not found), the form and
/// the register (an SGPR's code, a spill's lane).
pub(crate) fn site_fields(site: u32) -> (u32, u32, &'static str, u32) {
    let form = ["data", "number", "mask", "spill"][(site >> 7 & 3) as usize];
    (site >> 12, site >> 9 & 7, form, site & 0x7F)
}

/// The table as tab-separated lines, with a header.
pub(crate) fn table(tally: &Tally, name: impl Fn(u32) -> String) -> String {
    let mut out = String::from("shader\tjoin\tsampler_dword\tform\treg\tlanes_ran\tlanes_guessed\tshared_slot\n");
    for s in tally.ran() {
        let (offset, dword, form, reg) = site_fields(s.site);
        let dword = if dword == 7 { "?".to_string() } else { dword.to_string() };
        out.push_str(&format!(
            "{}\t0x{offset:x}\t{dword}\t{form}\t{reg}\t{}\t{}\t{}\n",
            name(s.tag),
            s.ran,
            s.guessed,
            if s.shared { "yes" } else { "no" }
        ));
    }
    out
}

#[cfg(target_os = "macos")]
static TALLY: Mutex<Tally> = Mutex::new(Tally { slots: Vec::new() });

/// At each present: every [`EVERY`] presents, reads the slots back (the buffer is shared memory;
/// a read during a dispatch sees some of its atomics, the next read the rest).
#[cfg(target_os = "macos")]
pub(super) fn present(t: &mut super::glue::MetalTitle, frame: u64) {
    if !baremetal_shader::emit::stale_sampler_probe() || frame % EVERY != 0 {
        return;
    }
    let Some(locks) = t.host.lock_words_made() else { return };
    let at = baremetal_shader::emit::STALE_PROBE_AT as usize;
    let n = 4 * baremetal_shader::emit::STALE_PROBE_SLOTS as usize;
    // SAFETY: the buffer is `VIEW_WRITES_BYTES` long (`NativeHost::lock_words`), which ends with
    // the slots, and stays alive while `locks` is held; the GPU writes it with atomics, so each
    // dword is read whole.
    let words: Vec<u32> = (0..n)
        .map(|k| unsafe { std::ptr::read_volatile(locks.ptr().add(at).cast::<u32>().add(k)) })
        .collect();
    let mut tally = TALLY.lock().unwrap_or_else(|e| e.into_inner());
    tally.take(&words);
    let ran = tally.ran();
    let guessed = ran.iter().filter(|s| s.guessed > 0).count();
    let lanes: u64 = ran.iter().map(|s| s.guessed).sum();
    tracing::info!(
        frame,
        joins_ran = ran.len(),
        joins_guessed = guessed,
        lanes_guessed = lanes,
        "BAREMETAL_STALE_SAMPLER_PROBE: programs run with a guessed sampler word (0)"
    );
    let text = table(&tally, name_of);
    if let Some(dir) = crate::shader_cache::first_binds_file().and_then(|f| f.parent()) {
        let path = dir.join("stale-sampler-probe.tsv");
        if let Err(e) = std::fs::write(&path, &text) {
            tracing::warn!(error = %e, path = %path.display(), "stale sampler probe: table not written");
        } else if frame == EVERY {
            tracing::info!(path = %path.display(), "stale sampler probe: table file");
        }
    }
    if frame % TABLE_EVERY == 0 {
        for line in text.lines() {
            tracing::info!("BAREMETAL_STALE_SAMPLER_PROBE {line}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Totals grow by what each counter grew since the last read, across a wrap of the 32-bit
    /// counter; a slot another join renames is marked shared; slots that never ran are left out.
    #[test]
    fn the_tally_adds_counter_growth_and_marks_shared_slots() {
        let site = 0x74c4 << 12 | 3 << 9 | 2 << 7 | 91;
        let mut tally = Tally::default();
        tally.take(&[7, site, 10, 4, 0, 0, 0, 0]);
        tally.take(&[7, site, 5, u32::MAX, 0, 0, 0, 0]);
        let s = &tally.slots[0];
        // 10 → 5 wraps: 2^32 - 5 more lanes ran; 4 → 2^32 - 1.
        assert_eq!((s.ran, s.guessed, s.shared), ((1 << 32) - 5 + 10, u64::from(u32::MAX), false));
        tally.take(&[8, site, 5, u32::MAX, 0, 0, 0, 0]);
        assert!(tally.slots[0].shared, "another program's join wrote the slot");
        assert_eq!(tally.ran().len(), 1);
        assert_eq!(site_fields(site), (0x74c4, 3, "mask", 91));
        let text = table(&tally, |tag| format!("p{tag}"));
        assert_eq!(text.lines().nth(1), Some(format!("p8\t0x74c4\t3\tmask\t91\t{}\t{}\tyes", s_ran(&tally), u32::MAX).as_str()));
    }

    fn s_ran(t: &Tally) -> u64 {
        t.slots[0].ran
    }
}
