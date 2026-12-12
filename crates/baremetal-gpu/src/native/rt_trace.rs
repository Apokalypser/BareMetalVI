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
