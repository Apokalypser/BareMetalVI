//! Native ray tracing (`BAREMETAL_RT_NATIVE=1`): a program's whole BVH walk replaced by one Metal
//! ray query. The walk's code, from its loop head to where its results are read, is rewritten
//! into the program's own node test for the top level (kept as the query's marker: `lower::bvh`
//! traces the ray instead of testing a node) and moves of the query's results into the registers
//! the code after the walk reads; the rest of the walk becomes `s_nop`s. Each walk is checked by
//! its instructions' words before it is rewritten; any mismatch leaves the program as it was.

use crate::native::{HwStage, NativeProgram};

const NOP: u32 = 0xbf80_0000;

/// One walk: the loop head, the node test kept as the marker with the instructions that set its
/// descriptor up (`descriptor`, the words before it), where the code after the walk starts, and
/// the registers it reads: hit status, distance.
struct Walk {
    head: usize,
    test: usize,
    descriptor: [u32; 5],
    test_words: [u32; 5],
    after: usize,
    after_word: u32,
    status: u8,
    t: u8,
}

/// The shadow-mask program `559d9f0184e15fe3` (directional shadows, checkerboard).
const WALKS: &[Walk] = &[Walk {
    head: 0x14a8,
    test: 0x1500,
    // s_mov_b32 s4, s8 (the structure's address over 256); s_brev_b32 s5, 1; s_mov_b32 s6, -1;
    // s_mov_b32 s7, 0x890003ff.
    descriptor: [0xbe84_0308, 0xbe85_0b81, 0xbe86_03c1, 0xbe87_03ff, 0x8900_03ff],
    test_words: [0xf198_9f07, 0x0001_1f1f, 0x0d0e_0b0f, 0x173b_141c, 0x0000_1516],
    after: 0x20b0,
    after_word: 0x7e30_0311,
    status: 17,
    t: 15,
}];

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
    let w = WALKS.iter().find(|w| {
        (0..5).all(|k| word(code, w.test + 4 * k) == Some(w.test_words[k]) && word(code, w.test - 20 + 4 * k) == Some(w.descriptor[k]))
            && word(code, w.after) == Some(w.after_word)
    })?;
    // The marker writes v[out..out+3]: status, distance.
    let out = (w.test_words[1] >> 8) as u8 & 0xff;
    let mut new: Vec<u32> = w.descriptor.to_vec();
    new.extend(w.test_words);
    new.extend([mov(w.status, out), mov(w.t, out + 1)]);
    while 4 * new.len() < w.after - w.head {
        new.push(NOP);
    }
    for (k, x) in new.iter().enumerate() {
        code[w.head + 4 * k..w.head + 4 * k + 4].copy_from_slice(&x.to_le_bytes());
    }
    Some(w.head + 20)
}

/// Whether the instruction at `at` of `code` is a walk's marker (only a rewritten walk has its
/// node test at its loop head).
pub(super) fn is_marker(code: &[u8], at: usize) -> bool {
    WALKS.iter().any(|w| w.head + 20 == at && (0..5).all(|k| word(code, at + 4 * k) == Some(w.test_words[k])))
}

#[cfg(test)]
mod tests {
    #[test]
    fn moves_encode_as_the_title_does() {
        // `v_mov_b32 v24, v17` at 0x20b0 of the shadow-mask program.
        assert_eq!(super::mov(24, 17), 0x7e30_0311);
    }
}
