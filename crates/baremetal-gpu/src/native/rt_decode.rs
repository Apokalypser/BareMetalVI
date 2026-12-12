//! Native ray tracing for bottom-level structures the geometry reader does not build (loaded from
//! disk, copied, compacted): their triangles read from the title's own nodes (`lower::bvh`'s
//! layouts) and built where they lie, so a top-level build finds them.
//!
//! A triangle node's vertices are 12-byte f32 triples at byte 0 of a 64-byte node, so with a
//! 4-byte vertex stride over the structure's memory each one is vertex `(offset + 12 k) / 4`.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Mutex;

/// Structures the geometry reader builds (their builds are recorded where the title makes them).
static READER: Mutex<Option<HashSet<u64>>> = Mutex::new(None);
/// Structures built from their nodes here, by the digest of their header.
static DECODED: Mutex<Option<HashMap<u64, u64>>> = Mutex::new(None);

/// Nodes walked at most per structure.
const MAX_NODES: usize = 1 << 20;
/// Structures read from their nodes at most per top-level build.
const PER_TOP: usize = 8;

pub(crate) fn reader_built(structure: u64) {
    if let Ok(mut s) = READER.lock() {
        s.get_or_insert_with(HashSet::new).insert(structure);
    }
}

fn words<const N: usize>(at: u64) -> Option<[u32; N]> {
    let mut b = [0u8; 256];
    let b = &mut b[..4 * N];
    super::safe_read(at as *const u8, b).then(|| std::array::from_fn(|i| u32::from_le_bytes(b[4 * i..4 * i + 4].try_into().unwrap_or_default())))
}

/// The triangles under the root of the structure at `base`: per geometry index, vertex indices
/// (stride 4 from `base`) at each triangle's primitive index, and the bytes the vertices span.
pub(crate) fn decode(base: u64) -> Option<(u32, Vec<Vec<u32>>)> {
    let read = |at: u64| words::<16>(at);
    let root = words::<16>(base)?[12];
    let mut stack = vec![root];
    let (mut geos, mut extent, mut walked) = (Vec::<Vec<u32>>::new(), 0u32, 0usize);
    while let Some(p) = stack.pop() {
        walked += 1;
        if p == u32::MAX || walked > MAX_NODES {
            continue;
        }
        let off = u64::from(p & !7) * 8;
        let ty = p & 7;
        if ty == 4 || ty == 5 {
            stack.extend(words::<4>(base + off)?.into_iter().rev());
            continue;
        }
        if ty > 3 {
            continue;
        }
        let w = read(base + off)?;
        // GPURT's vertex table; types 2 and 3 cover V4, over the id fields.
        let (v, prim) = match ty {
            0 => ([0, 1, 2], Some(w[13])),
            1 => ([1, 3, 2], Some(w[14])),
            2 => ([2, 3, 4], None),
            _ => ([2, 4, 0], None),
        };
        let g = if ty < 2 { (w[12] >> 8) as usize } else { 0 };
        if g >= 4096 {
            continue;
        }
        if geos.len() <= g {
            geos.resize(g + 1, Vec::new());
        }
        let first = u32::try_from(off / 4).ok()?;
        let tri = v.map(|k| first + 3 * k);
        extent = extent.max(4 * (first + 3 * v.iter().max().copied().unwrap_or(0)) + 12);
        let ix = &mut geos[g];
        match prim.map(|p| p as usize).filter(|&p| p < (1 << 22)) {
            Some(p) => {
                if ix.len() < 3 * (p + 1) {
                    // shortcut: unfilled primitives are degenerate (vertex 0 thrice), which never hit.
                    ix.resize(3 * (p + 1), 0);
                }
                ix[3 * p..3 * p + 3].copy_from_slice(&tri);
            }
            None => ix.extend_from_slice(&tri),
        }
    }
    for g in &mut geos {
        if g.is_empty() {
            g.extend_from_slice(&[0, 0, 0]);
        }
    }
    (!geos.is_empty() && extent > 0).then_some((extent, geos))
}

fn digest(base: u64) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    words::<16>(base)?.hash(&mut h);
    Some(h.finish())
}

/// Before a top-level build of `count` instance records at `records`: builds for the structures
/// they name that neither the geometry reader nor an earlier call built (or whose header changed).
#[cfg(target_os = "macos")]
pub(crate) fn before_top(l: &mut super::glue::MetalList, records: u64, count: u32) {
    let reader = READER.lock().ok().and_then(|r| r.clone()).unwrap_or_default();
    let mut wanted = Vec::new();
    {
        let Ok(mut done) = DECODED.lock() else { return };
        let done = done.get_or_insert_with(HashMap::new);
        let mut seen = HashSet::new();
        for i in 0..u64::from(count) {
            let Some([b]) = words::<1>(records + 128 * i + 60) else { continue };
            let blas = u64::from(b) << 8;
            if blas == 0 || reader.contains(&blas) || !seen.insert(blas) {
                continue;
            }
            let Some(d) = digest(blas) else { continue };
            if done.get(&blas) != Some(&d) {
                done.insert(blas, d);
                wanted.push(blas);
                if wanted.len() >= PER_TOP {
                    break;
                }
            }
        }
    }
    for blas in wanted {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let t = std::time::Instant::now();
        let got = decode(blas);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if n % 100 == 0 {
            let tris = got.as_ref().map_or(0, |g| g.1.iter().map(|ix| ix.len() / 3).sum::<usize>());
            tracing::info!(n, blas = format_args!("{blas:#x}"), ok = got.is_some(), tris, us = t.elapsed().as_micros() as u64, "rt: structure read from its nodes");
        }
        let Some((extent, geos)) = got else { continue };
        let geometries = geos.into_iter().map(|ix| (blas, 4, extent / 4, Rc::new(ix))).collect::<Vec<_>>();
        l.list.cmds.push(super::list::Cmd::RtBuild { structure: blas, geometries: Rc::new(geometries), instances: None });
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_pair_node_under_a_box_gives_both_triangles_at_their_primitive_indices() {
        let mut m = vec![0u32; 64];
        m[12] = (64 / 8) | 4; // root: the box node at byte 64
        m[16..20].copy_from_slice(&[128 / 8, (128 / 8) | 1, u32::MAX, u32::MAX]);
        // The triangle node at byte 128: V0-V3, geometry 0, primitives 0 and 1.
        m[32 + 13] = 0;
        m[32 + 14] = 1;
        let base = m.as_ptr() as u64;
        let (extent, geos) = super::decode(base).unwrap();
        assert_eq!(geos, vec![vec![32, 35, 38, 35, 41, 38]]);
        assert_eq!(extent, 4 * 41 + 12);
    }
}
