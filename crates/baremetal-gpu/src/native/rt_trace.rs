//! `BAREMETAL_TRACE_RT_INPUTS=1`: logs what each builder program is given (its first dispatches), for building native Metal structures from the same inputs: the
//! dispatch's root arguments, and the 64-bit addresses among its root constants with the first bytes
//! they point at. At most [`MAX_LINES`] per program. Hooked from `ic_trace`.

use super::glue::MetalList;
use super::list::Root;
use crate::object::This;
use std::sync::atomic::{AtomicU64, Ordering};

const MAX_LINES: u64 = 3;
/// Dispatches seen per builder program.
static SEEN: std::sync::Mutex<Option<std::collections::HashMap<String, u64>>> = std::sync::Mutex::new(None);
static TOTAL: AtomicU64 = AtomicU64::new(0);

fn hex(at: u64, n: usize) -> String {
    let mut b = vec![0u8; n];
    if at == 0 || !super::safe_read(at as *const u8, &mut b) {
        return "-".into();
    }
    b.chunks(4).map(|w| format!("{:08x}", u32::from_le_bytes(w.try_into().unwrap_or_default()))).collect::<Vec<_>>().join(",")
}

/// Right after a compute dispatch on `l`.
pub(super) fn after(l: &MetalList) {
    if !baremetal_core::switch_on!(baremetal_core::switches::TRACE_RT_INPUTS) || !crate::pipeline::is_builder(l.pipeline as This) {
        return;
    }
    let Some((stages, _)) = crate::pipeline::native_stages(l.pipeline as This) else { return };
    let Some(hash) = stages.first().map(|(_, s)| s.hash.clone()) else { return };
    super::rt_native::trace(l, &hash);
    let n = {
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        let map = seen.get_or_insert_with(Default::default);
        let c = map.entry(hash.clone()).or_default();
        *c += 1;
        let c = *c;
        if TOTAL.fetch_add(1, Ordering::Relaxed) % 500 == 499 {
            let mut all: Vec<_> = seen.as_ref().map(|m| m.iter().map(|(h, n)| format!("{}:{n}", &h[..8])).collect()).unwrap_or_default();
            all.sort();
            tracing::info!("RT_PROGRAMS {}", all.join(" "));
        }
        c
    };
    // Dispatch 300 again: the builds reuse their addresses each frame, so by then memory holds
    // what the GPU wrote for earlier frames (at record time the chain's inputs are not written yet).
    if n > MAX_LINES && !(300..300 + MAX_LINES).contains(&n) {
        return;
    }
    let mut out = String::new();
    for (slot, r) in l.list.compute_args().iter().enumerate() {
        match r {
            Some(Root::Constants(c)) => {
                out += &format!(" r{slot}=c[{}]", c.iter().map(|w| format!("{w:x}")).collect::<Vec<_>>().join(","));
                // Address pairs among the constants (low, high < 2^16): what they point at.
                for (i, p) in c.windows(2).enumerate() {
                    let at = u64::from(p[0]) | u64::from(p[1] & 0xff) << 32;
                    if p[1] != 0 && p[1] >> 16 == 0 && at % 4 == 0 {
                        out += &format!(" r{slot}.{i}@{at:x}=[{}]", hex(at, 256));
                    }
                }
            }
            Some(Root::View(at)) => out += &format!(" r{slot}=v{at:x}[{}]", hex(*at, 256)),
            Some(Root::Table(_, i)) => out += &format!(" r{slot}=t{i}"),
            None => {}
        }
    }
    tracing::info!("RT_INPUT prog={} n={n} {out}", &hash[..8]);
}

/// Dumps the title's top-level structure at `a` (its header, the first instance nodes) and, for the
/// first instance, its bottom-level structure (header, the first triangle nodes): node pointers
/// and words, walking box nodes from the roots (`lower::bvh`'s layouts).
pub(super) fn dump_tree(a: u64, records: u64) {
    let words = |at: u64, n: usize| -> Vec<u32> {
        let mut b = vec![0u8; 4 * n];
        if !super::safe_read(at as *const u8, &mut b) {
            return Vec::new();
        }
        b.chunks(4).map(|w| u32::from_le_bytes(w.try_into().unwrap_or_default())).collect()
    };
    let show = |v: &[u32]| v.iter().map(|w| format!("{w:08x}")).collect::<Vec<_>>().join(",");
    // Leaves of type `want` (pointer, address) under the root of the structure at `base`.
    let leaves = |base: u64, want: &[u32], max: usize| -> Vec<(u32, u64)> {
        let head = words(base, 16);
        let Some(&root) = head.get(12) else { return Vec::new() };
        let mut stack = vec![root];
        let mut out = Vec::new();
        let mut steps = 0;
        while let Some(p) = stack.pop() {
            steps += 1;
            if steps > 10000 || out.len() >= max || p == u32::MAX {
                continue;
            }
            let at = base + u64::from(p & !7) * 8;
            let ty = p & 7;
            if ty == 4 || ty == 5 {
                stack.extend(words(at, 4).into_iter().rev());
            } else if want.contains(&ty) || (want.contains(&0) && ty < 4) {
                out.push((p, at));
            }
        }
        out
    };
    let head = words(a, 16);
    tracing::info!("RT_TREE tlas {a:x} records-a={:x} leaves-at={:x} count={:x}", records.wrapping_sub(a), head.get(13).copied().unwrap_or(0), head.get(3).copied().unwrap_or(0));
    let inst = leaves(a, &[6], 4);
    for &(p, at) in &inst {
        tracing::info!("RT_TREE instance ptr={p:x} at={at:x} [{}]", show(&words(at, 32)));
    }
    // Low bytes of the triangle nodes' +48 word and the instance flags, over many instances.
    let mut low = std::collections::BTreeMap::<u32, u32>::new();
    let mut flags = std::collections::BTreeMap::<u32, u32>::new();
    for &(_, at) in &leaves(a, &[6], 300) {
        let w = words(at, 16);
        let (Some(&f), Some(&b)) = (w.get(13), w.get(15)) else { continue };
        *flags.entry(f >> 24).or_default() += 1;
        let blas = u64::from(b) << 8;
        for (_, t) in leaves(blas, &[0], 200) {
            if let Some(&x) = words(t, 13).get(12) {
                *low.entry(x & 0xff).or_default() += 1;
            }
        }
    }
    tracing::info!("RT_TREE low48={low:x?} instflags={flags:x?}");
    if let Some(&(_, at)) = inst.first() {
        let w = words(at, 32);
        for (name, blas) in [("+56", w.get(14).map(|&x| u64::from(x) | u64::from(w[15] & 0xff) << 32)), ("+60<<8", w.get(15).map(|&x| u64::from(x) << 8))] {
            let Some(blas) = blas else { continue };
            tracing::info!("RT_TREE blas{name} {blas:x} header=[{}]", show(&words(blas, 32)));
            for (p, at) in leaves(blas, &[0], 4) {
                tracing::info!("RT_TREE triangle ptr={p:x} at={at:x} [{}]", show(&words(at, 16)));
            }
        }
    }
}
