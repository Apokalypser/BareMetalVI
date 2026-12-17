//! Native ray tracing (`BAREMETAL_RT_NATIVE=1`): Metal structures built from the inputs the title's
//! BVH builder is given, beside the builder's own nodes. This part reads the geometry of a
//! bottom-level build: the geometry table of the builder's geometry reader (`5062bc7a`, root
//! parameter 5) and the triangles' vertex indices, decoded from the title's index formats.

/// One geometry of a bottom-level build, as the geometry table gives it (32 bytes each).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Geometry {
    pub vertices: u64,
    pub indices: u64,
    /// Bytes from one vertex to the next.
    pub stride: u32,
    /// The table's bit 15 of the stride word: the builder swaps the first and third index.
    pub flip: bool,
    /// DXGI format of the positions (6: three floats).
    pub vertex_format: u16,
    /// 42 (three `u32`), 57 (three `u16`) or 53 (the packed clusters, [`decode_packed`]).
    pub index_format: u16,
}

pub(crate) const INDEX_R32: u16 = 42;
pub(crate) const INDEX_R16: u16 = 57;
pub(crate) const INDEX_PACKED: u16 = 53;
pub(crate) const GEOMETRY_BYTES: usize = 32;

impl Geometry {
    /// A table entry; `None` for an empty one, which ends the table.
    pub(crate) fn parse(e: &[u8]) -> Option<Geometry> {
        let d = |o: usize| u32::from_le_bytes(e[o..o + 4].try_into().unwrap_or_default());
        let q = |o: usize| u64::from(d(o)) | u64::from(d(o + 4)) << 32;
        let (vertices, indices) = (q(0), q(8));
        if vertices == 0 || indices == 0 {
            return None;
        }
        Some(Geometry {
            vertices,
            indices,
            stride: d(24) & 0x7fff,
            flip: d(24) & 0x8000 != 0,
            vertex_format: d(28) as u16,
            index_format: (d(28) >> 16) as u16,
        })
    }
}

/// The triangles of a geometry in the packed format (53), read through `read` (title address,
/// bytes): `None` when the data cannot be read or is not well formed.
///
/// At the index address `a`: a 12-byte header (`h0` bits 0-16 the cluster count, `h1` the triangle
/// count), the clusters from `a + 12` (16 bytes each, the second dword's low half and bit 14 of the
/// first the cluster's first index entry), one word per triangle from `a + 12 + 16 * h0` (bits
/// 21-31 the cluster, three 7-bit offsets into its entries from bit 0, 7 and 14), and the `u16`
/// vertex indices from `a + 12 + 16 * h0 + 4 * h1` (the builder `5062bc7a`, 0x1b8-0x38c).
pub(crate) fn decode_packed(a: u64, flip: bool, read: &mut dyn FnMut(u64, &mut [u8]) -> bool) -> Option<Vec<u32>> {
    let mut head = [0u8; 12];
    if !read(a, &mut head) {
        return None;
    }
    let h = |i: usize| u32::from_le_bytes(head[4 * i..4 * i + 4].try_into().unwrap_or_default());
    let (clusters, triangles) = (h(0) & 0x1_ffff, h(1));
    if triangles == 0 || triangles > 1 << 24 {
        return None;
    }
    let mut cl = vec![0u8; 16 * clusters as usize];
    let mut words = vec![0u8; 4 * triangles as usize];
    let words_at = a + 12 + 16 * u64::from(clusters);
    if !read(a + 12, &mut cl) || !read(words_at, &mut words) {
        return None;
    }
    let entries_at = words_at + 4 * u64::from(triangles);
    let word = |b: &[u8], i: usize| u32::from_le_bytes(b[4 * i..4 * i + 4].try_into().unwrap_or_default());
    // Exactly the index entries the triangles reach (what follows them may not be mapped).
    let mut last = 0u32;
    for t in 0..triangles as usize {
        let w = word(&words, t);
        let c = (w >> 21) as usize;
        if c >= clusters as usize {
            return None;
        }
        let base = (word(&cl, 4 * c + 1) & 0xffff) | ((word(&cl, 4 * c) >> 14) & 1) << 16;
        last = last.max(base + (w & 0x7f).max((w >> 7) & 0x7f).max((w >> 14) & 0x7f) + 1);
    }
    let mut entries = vec![0u8; 2 * last as usize];
    if !read(entries_at, &mut entries) {
        return None;
    }
    let entry = |i: u32| -> Option<u32> {
        let o = 2 * i as usize;
        entries.get(o..o + 2).map(|e| u32::from(u16::from_le_bytes([e[0], e[1]])))
    };
    let mut out = Vec::with_capacity(3 * triangles as usize);
    for t in 0..triangles as usize {
        let w = word(&words, t);
        let c = (w >> 21) as usize;
        let base = (word(&cl, 4 * c + 1) & 0xffff) | ((word(&cl, 4 * c) >> 14) & 1) << 16;
        let mut tri = [entry(base + (w & 0x7f))?, entry(base + ((w >> 7) & 0x7f))?, entry(base + ((w >> 14) & 0x7f))?];
        if flip {
            tri.swap(0, 2);
        }
        out.extend(tri);
    }
    Some(out)
}

/// The triangles of `g` (`count` of them for the plain formats), as `u32` vertex indices.
pub(crate) fn indices(g: &Geometry, count: u32, read: &mut dyn FnMut(u64, &mut [u8]) -> bool) -> Option<Vec<u32>> {
    let mut out = match g.index_format {
        INDEX_PACKED => return decode_packed(g.indices, g.flip, read),
        INDEX_R32 => {
            let mut b = vec![0u8; 12 * count as usize];
            read(g.indices, &mut b).then_some(())?;
            b.chunks(4).map(|c| u32::from_le_bytes(c.try_into().unwrap_or_default())).collect::<Vec<_>>()
        }
        INDEX_R16 => {
            let mut b = vec![0u8; 6 * count as usize];
            read(g.indices, &mut b).then_some(())?;
            b.chunks(2).map(|c| u32::from(u16::from_le_bytes([c[0], c[1]]))).collect::<Vec<_>>()
        }
        _ => return None,
    };
    if g.flip {
        out.chunks_mut(3).for_each(|t| t.swap(0, 2));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two clusters (bases 0 and 0x10005, the second through bit 14 of its first dword), three
    /// triangles, and the entries they point at.
    fn packed() -> (Vec<u8>, Vec<u32>) {
        let mut m = Vec::new();
        let w = |m: &mut Vec<u8>, v: u32| m.extend(v.to_le_bytes());
        w(&mut m, 2); // h0: clusters
        w(&mut m, 3); // h1: triangles
        w(&mut m, 0); // h2
        for v in [0, 0, 0, 0, 1 << 14, 5, 0, 0] {
            w(&mut m, v);
        }
        let tri = |c: u32, a: u32, b: u32, d: u32| c << 21 | d << 14 | b << 7 | a;
        for t in [tri(0, 0, 1, 2), tri(0, 2, 1, 3), tri(1, 0, 2, 1)] {
            w(&mut m, t);
        }
        let mut entries = vec![0u16; 0x10005 + 128];
        entries[..4].copy_from_slice(&[10, 11, 12, 13]);
        entries[0x10005..0x10008].copy_from_slice(&[20, 21, 22]);
        m.extend(entries.iter().flat_map(|e| e.to_le_bytes()));
        (m, vec![10, 11, 12, 12, 11, 13, 20, 22, 21])
    }

    fn reader(m: &[u8]) -> impl FnMut(u64, &mut [u8]) -> bool + '_ {
        |at, out| {
            let at = at as usize - 0x1000;
            m.get(at..at + out.len()).map(|s| out.copy_from_slice(s)).is_some()
        }
    }

    #[test]
    fn packed_indices_decode_through_their_clusters() {
        let (m, want) = packed();
        assert_eq!(decode_packed(0x1000, false, &mut reader(&m)), Some(want.clone()));
        let flipped: Vec<u32> = want.chunks(3).flat_map(|t| [t[2], t[1], t[0]]).collect();
        assert_eq!(decode_packed(0x1000, true, &mut reader(&m)), Some(flipped));
    }

    #[test]
    fn only_the_entries_the_triangles_reach_are_read() {
        let (mut m, want) = packed();
        m.truncate(m.len() - 2 * 125); // nothing past the last entry used
        assert_eq!(decode_packed(0x1000, false, &mut reader(&m)), Some(want));
    }

    #[test]
    fn geometry_entries_parse_and_an_empty_one_ends_the_table() {
        let mut e = [0u8; 32];
        e[..8].copy_from_slice(&0x7d_d1d6_0000u64.to_le_bytes());
        e[8..16].copy_from_slice(&0x7a_6cfe_e2e0u64.to_le_bytes());
        e[24..28].copy_from_slice(&0x800cu32.to_le_bytes());
        e[28..32].copy_from_slice(&0x0035_0006u32.to_le_bytes());
        let g = Geometry::parse(&e).unwrap();
        assert_eq!((g.stride, g.flip, g.vertex_format, g.index_format), (12, true, 6, INDEX_PACKED));
        assert_eq!(Geometry::parse(&[0; 32]), None);
    }
}

/// The builder program that bounds a top-level build's instances (`c85822de`).
pub(crate) const INSTANCE_BOUNDS: &str = "c85822de2e41cfaa";

/// The geometry reader's hash prefix.
pub(crate) const GEOMETRY_READER: &str = "5062bc7a48e842f8";

/// A bottom-level build as recorded: the console structure it writes and its triangles.
pub(crate) struct Build {
    pub structure: u64,
    /// The builder's work items (`r8[9]`, a triangle or a pair of them each).
    pub items: u32,
    pub geometries: Vec<(Geometry, Vec<u32>)>,
}

/// The build a dispatch of the geometry reader on `l` makes, read from title memory now.
#[cfg(target_os = "macos")]
pub(crate) fn build_of(l: &super::glue::MetalList) -> Option<Build> {
    use super::list::Root;
    let args = l.list.compute_args();
    let Some(Some(Root::View(table))) = args.get(5) else { return None };
    let Some(Some(Root::Constants(c))) = args.get(8) else { return None };
    let (structure, items) = (u64::from(*c.first()?) | u64::from(*c.get(1)?) << 32, *c.get(9)?);
    let mut read = |at: u64, out: &mut [u8]| super::safe_read(at as *const u8, out);
    let mut geometries = Vec::new();
    // shortcut: the table's length is not known; it ends at an empty entry, at most 64 read.
    for i in 0..64u64 {
        let mut e = [0u8; GEOMETRY_BYTES];
        if !read(table + i * GEOMETRY_BYTES as u64, &mut e) {
            break;
        }
        let Some(g) = Geometry::parse(&e) else { break };
        let ix = indices(&g, items, &mut read)?;
        geometries.push((g, ix));
    }
    Some(Build { structure, items, geometries })
}

/// `BAREMETAL_TRACE_RT_INPUTS`: one line per bottom-level build (the first 200).
#[cfg(target_os = "macos")]
pub(crate) fn trace(l: &super::glue::MetalList, hash: &str) {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if !hash.starts_with(GEOMETRY_READER) || N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) >= 200 {
        return;
    }
    let Some(b) = build_of(l) else {
        tracing::info!("RT_BUILD unreadable");
        return;
    };
    let geos: Vec<String> = b
        .geometries
        .iter()
        .map(|(g, ix)| format!("{}:{}/{}t max={} s={} f={}", g.index_format, g.vertex_format, ix.len() / 3, ix.iter().max().unwrap_or(&0), g.stride, u8::from(g.flip)))
        .collect();
    tracing::info!("RT_BUILD at={:#x} items={} geos=[{}]", b.structure, b.items, geos.join(" "));
}

/// `BAREMETAL_RT_NATIVE=1`: right after a dispatch on `l`, a dispatch of the geometry reader also
/// records a bottom-level Metal build of the same geometry.
#[cfg(target_os = "macos")]
pub(crate) fn record(l: &mut super::glue::MetalList) {
    use std::rc::Rc;
    if !on() || !crate::pipeline::is_builder(l.pipeline as crate::object::This) {
        return;
    }
    let Some((stages, _)) = crate::pipeline::native_stages(l.pipeline as crate::object::This) else { return };
    let Some(hash) = stages.first().map(|(_, s)| s.hash.clone()) else { return };
    if hash.starts_with(INSTANCE_BOUNDS) {
        // Root constants 0: the top-level structure, its instance records (128 bytes each, written
        // on the GPU before this dispatch), their count.
        let args = l.list.compute_args();
        let Some(Some(super::list::Root::Constants(c))) = args.first() else { return };
        if c.len() >= 5 && c[4] > 0 {
            let (structure, records) = (u64::from(c[0]) | u64::from(c[1]) << 32, u64::from(c[2]) | u64::from(c[3]) << 32);
            let count = c[4];
            super::rt_decode::before_top(l, records, count);
            l.list.cmds.push(super::list::Cmd::RtBuild { structure, geometries: Rc::new(Vec::new()), instances: Some((records, count)) });
            // Diagnostics: the title's own tree of an earlier frame's build at the same address.
            static TOPS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = TOPS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if (n == 3000 || n == 3001) && baremetal_core::switch_on!(baremetal_core::switches::TRACE_RT_INPUTS) {
                super::rt_trace::dump_tree(structure, records);
            }
        }
        return;
    }
    if !hash.starts_with(GEOMETRY_READER) {
        return;
    }
    let Some(b) = build_of(l) else {
        static SAID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        if SAID.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 8 {
            tracing::warn!("rt: a bottom-level build's geometry could not be read");
        }
        return;
    };
    let geometries = b
        .geometries
        .into_iter()
        .filter(|(g, ix)| g.vertex_format == 6 && !ix.is_empty())
        .map(|(g, ix)| (g.vertices, g.stride, ix.iter().max().map_or(0, |m| m + 1), Rc::new(ix)))
        .collect::<Vec<_>>();
    super::rt_decode::reader_built(b.structure);
    l.list.cmds.push(super::list::Cmd::RtBuild { structure: b.structure, geometries: Rc::new(geometries), instances: None });
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 2000 == 0 {
        let (kept, built, triangles, top, top_built) = baremetal_metal::gfx::rt_build::counts();
        let refits = baremetal_metal::gfx::rt_build::refits();
        tracing::info!(kept, built, refits, triangles, top, top_built, "rt: structures");
    }
}

/// Whether native ray tracing is on.
pub(crate) fn on() -> bool {
    baremetal_core::switch_on!(baremetal_core::switches::RT_NATIVE)
}

#[cfg(all(test, target_os = "macos"))]
mod convert_tests {
    /// `RT_CONTAINER=<compute container with a walk rt_patch knows>`: the walk becomes a ray query
    /// and the converter takes it with the table and slots in the layout.
    #[test]
    #[ignore]
    fn a_walk_converts_with_the_structure_slots() {
        let Ok(path) = std::env::var("RT_CONTAINER") else { return };
        let container = std::fs::read(path).expect("readable");
        let options = baremetal_shader::emit::Options { native_rt: true, ..super::super::shaders::options() };
        let shader = baremetal_shader::emit::translate_with(&container, options).expect("translated");
        assert!(shader.rt_structures);
        let layout = super::super::list::Binding::of(&shader).layout().expect("layout");
        let msc = baremetal_metal::msc::Msc::open_default();
        let (_, lib) = msc.convert_with(&shader.dxil, None, Some(&layout), false).expect("converted");
        assert!(!lib.is_empty());
        let locations = msc.locations(&layout).expect("locations");
        eprintln!("{} bytes; locations {locations:?}", lib.len());
    }
}
