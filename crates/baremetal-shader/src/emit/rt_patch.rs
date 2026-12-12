//! Native ray tracing (`BAREMETAL_RT_NATIVE=1`): a program's whole BVH walk replaced by one Metal
//! ray query. The walk's code, from its loop head to where its results are read, is rewritten
//! into the program's own node test for the top level (kept as the query's marker: `lower::bvh`
//! traces the ray instead of testing a node) and moves of the query's results into the registers
//! the code after the walk reads; the rest of the walk becomes `s_nop`s. Each walk is checked by
//! its instructions' words before it is rewritten; any mismatch leaves the program as it was.

use crate::native::{HwStage, NativeProgram};

const NOP: u32 = 0xbf80_0000;

/// One walk: the loop head, the straight-line code that sets up the top-level node test
/// (`prelude`: its operands and descriptor as on the first pass through the loop), the
/// node test kept as the marker, where the code after the walk starts (with its first word), and
/// the registers it reads: hit status, distance (if it reads it). The mask is read off the walk's
/// instance test (559d: mask byte at least 0x40 or 0x80 set, `s_cmp_lt_u32 0x3fffffff, s4`; the
/// distant-shadow walks: bit 28 of that dword).
struct Walk {
    head: usize,
    prelude: &'static [u32],
    test: &'static [u32],
    after: usize,
    after_word: u32,
    status: u8,
    t: Option<u8>,
    /// The instance mask bits the walk takes (it tests the instance's mask byte itself).
    mask: u8,
}

/// Directional-light shadow walks whose results are only "hit or not" (and distance): the
/// shadow-mask program (checkerboard) and two distant-shadow programs. Generated from their
/// disassembly: a walk whose code after it reads more of the hit is left alone.
const WALKS: &[Walk] = &[
    // `559d9f0184e15fe3`.
    Walk {
        head: 0x14a8,
        prelude: &[0xbf800000, 0x7e3e0228, 0xbe840308, 0xbe850b81, 0xbe8603c1, 0xbe8703ff, 0x890003ff],
        test: &[0xf1989f07, 0x00011f1f, 0x0d0e0b0f, 0x173b141c, 0x00001516],
        after: 0x20b0,
        after_word: 0x7e300311,
        status: 17,
        t: Some(15),
        mask: 0xc0,
    },
    // `afeea48bbb9913ad`.
    Walk {
        head: 0x978,
        prelude: &[0xbf800000, 0x7e4e0243, 0x7e50023b, 0x7e52023d, 0x7e58023c, 0x7e5a023a, 0xbe9c0302, 0xbe9d0b81, 0xbe9e03c1, 0xbe9f03ff, 0x890003ff, 0x7e54033e],
        test: &[0xf1989f07, 0x00072727, 0x201e1824, 0x3e2c3f29, 0x00002d28],
        after: 0x15b4,
        after_word: 0x7e460321,
        status: 33,
        t: None,
        mask: 0x10,
    },
    // `e8c962358d862e3f` (its descriptor's `s24` is carried round the loop: the prelude reads
    // `s36`, which it holds on the first pass, `s_mov_b32 s0, s36` for the title's `s0, s24`).
    Walk {
        head: 0x908,
        prelude: &[0xbf800000, 0x7e480243, 0x7e4a022d, 0x7e4c0240, 0x7e4e024a, 0x7e50022f, 0x7e52022e, 0x7e54023f, 0xbe800324, 0xbe810b81, 0xbe8203c1, 0xbe8303ff, 0x890003ff],
        test: &[0xf1989f07, 0x00002424, 0x1d1a1121, 0x26272529, 0x0000282a],
        after: 0x14f8,
        after_word: 0x7e40031f,
        status: 31,
        t: None,
        mask: 0x10,
    },
];

fn word(code: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(code.get(at..at + 4)?.try_into().ok()?))
}

/// `v_mov_b32 v{dst}, v{src}`.
fn mov(dst: u8, src: u8) -> u32 {
    0x7e00_0200 | u32::from(dst) << 17 | (256 + u32::from(src))
}

/// Rewrites the walk `native` holds, if it is one of [`WALKS`]: the offset of the marker.
pub(super) fn rewrite(native: &mut NativeProgram) -> Option<usize> {
    if native.stage != HwStage::Cs {
        return None;
    }
    let code = &mut native.code;
    let has = |at: usize, words: &[u32]| words.iter().enumerate().all(|(k, &w)| word(code, at + 4 * k) == Some(w));
    let w = WALKS.iter().find(|w| {
        let test = w.after - 4 * w.test.len();
        // The test is somewhere in the walk (the prelude is written, not looked for).
        (w.head..test).step_by(4).any(|at| has(at, w.test))
            && word(code, w.after) == Some(w.after_word)
    })?;
    // The marker writes v[out..out+3]: status, distance.
    let out = (w.test[1] >> 8) as u8;
    let mut new: Vec<u32> = w.prelude.to_vec();
    new.extend(w.test);
    new.push(mov(w.status, out));
    new.extend(w.t.map(|t| mov(t, out + 1)));
    if 4 * new.len() > w.after - w.head {
        return None;
    }
    while 4 * new.len() < w.after - w.head {
        new.push(NOP);
    }
    for (k, x) in new.iter().enumerate() {
        code[w.head + 4 * k..w.head + 4 * k + 4].copy_from_slice(&x.to_le_bytes());
    }
    Some(w.head + 4 * w.prelude.len())
}

/// The instance mask of the walk whose marker is the instruction at `at` of `code`, if it is one
/// (only a rewritten walk has its node test right after its prelude at its loop head).
pub(super) fn marker_mask(code: &[u8], at: usize) -> Option<u8> {
    WALKS
        .iter()
        .find(|w| w.head + 4 * w.prelude.len() == at && w.test.iter().enumerate().all(|(k, &x)| word(code, at + 4 * k) == Some(x)))
        .map(|w| w.mask)
}

#[cfg(test)]
mod tests {
    #[test]
    fn moves_encode_as_the_title_does() {
        // `v_mov_b32 v24, v17` at 0x20b0 of the shadow-mask program.
        assert_eq!(super::mov(24, 17), 0x7e30_0311);
    }
}
