//! Native ray tracing (`BAREMETAL_RT_NATIVE=1`): a program's whole BVH walk replaced by one Metal
//! ray query. The walk's code, from its loop head to where its results are read, is rewritten
//! into the program's own node test for the top level (kept as the query's marker: `lower::bvh`
//! traces the ray instead of testing a node) and moves of the query's results into the registers
//! the code after the walk reads; the rest of the walk becomes `s_nop`s. Each walk is checked by
//! its instructions' words before it is rewritten; any mismatch leaves the program as it was.

use crate::native::{HwStage, NativeProgram};

const NOP: u32 = 0xbf80_0000;

/// What a register after a walk takes from the ray query.
#[derive(Clone, Copy)]
pub(super) enum Out {
    /// Nonzero on a hit (the title's hit node or status).
    Status,
    /// The hit's distance.
    T,
    /// The hit's instance contribution plus geometry index (D3D12's hit group index, as the
    /// title adds the instance node's +52 and the triangle node's +48 >> 8).
    HitGroup,
}

/// Code after a walk replaced too: the title's words at `at` and ours (as many).
struct Post {
    at: usize,
    title: &'static [u32],
    ours: &'static [u32],
}

/// One walk: the loop head, the straight-line code that sets up the top-level node test
/// (`prelude`: its operands and descriptor), the node test kept as the marker, where the code
/// after the walk starts (with its first word), the registers it reads with what they take, the
/// instance mask bits the walk tests itself, and code after the walk that read the hit's nodes.
struct Walk {
    head: usize,
    prelude: &'static [u32],
    test: &'static [u32],
    after: usize,
    after_word: u32,
    outs: &'static [(u8, Out)],
    mask: u8,
    post: Option<Post>,
}

/// Walks whose code after them reads at most hit status, distance and hit group index.
/// Generated from the programs' disassembly (`~/victory-data/rt-walk-tools/gen2.py`): the
/// prelude is the straight-line code before the walk's first top-level node test (the loop is
/// gone after the rewrite, so it reads the first pass's values), the mask is read off the walk's
/// own instance test, and a hit group read (instance +52 plus triangle +48 >> 8) becomes a move.
const WALKS: &[Walk] = &[
    // `17829ac71aab4e8d`.
    Walk {
        head: 0x970,
        prelude: &[0xbf800000, 0x7e44025e, 0x7e460247, 0x7e480245, 0x7e4a0246, 0xbe800310, 0xbe810b81, 0xbe8203c1, 0xbe8303ff, 0x890003ff],
        test: &[0xf1989f07, 0x00002222, 0x1514131e, 0x23161211, 0x00002425],
        after: 0x17d8,
        after_word: 0x7e360280,
        outs: &[(28, Out::Status), (29, Out::HitGroup)],
        mask: 0xa0,
        post: Some(Post { at: 0x17ec, title: &[0x2c3c3a83, 0x7e3e0280, 0x8701ff38, 0xffffff00, 0x8700ff39, 0x000000ff, 0x7e360280, 0xd6ff001e, 0x00023c86, 0xd70f6a1e, 0x0000031e, 0x50403e00, 0x7d8a3a80, 0xd4c50000, 0x00023880, 0x383e3cb4, 0x8700006a, 0xdc308000, 0x197d001f, 0xbe803c00, 0xbf880013, 0x383e3cbc, 0x2c363883, 0x7e380280, 0x7e3c0280, 0xdc308000, 0x1d7d001f, 0xd6ff001b, 0x00023686, 0xbf8c3f70, 0xd6ff001d, 0x00023a88, 0xd70f6a1b, 0x0002371d, 0x5038391e, 0x383636b0, 0xdc308000, 0x1b7d001b, 0xbf8c3f70, 0x2c363688, 0xbefe0300, 0xbf8c3f70], ours: &[0x7e32031d, 0x7e360280, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000] }),
    },
    // `17829ac71aab4e8d`.
    Walk {
        head: 0x1a98,
        prelude: &[0xbf800000, 0x7e420251, 0x7e440246, 0x7e460247, 0x7e480248, 0xbe800310, 0xbe810b81, 0xbe8203c1, 0xbe8303ff, 0x890003ff],
        test: &[0xf1989f07, 0x00002121, 0x1514131a, 0x24161211, 0x00002223],
        after: 0x28f0,
        after_word: 0x36223884,
        outs: &[(28, Out::Status), (26, Out::T)],
        mask: 0xa0,
        post: None,
    },
    // `32ed072b9f845048`.
    Walk {
        head: 0x170,
        prelude: &[0xbf800000, 0x7e220220, 0xbe800304, 0xbe810b81, 0xbe8203c1, 0xbe8303ff, 0x890003ff],
        test: &[0xf1989f07, 0x00001111, 0x03020104, 0x080b0906, 0x00000c0a],
        after: 0xcc8,
        after_word: 0x7d8a0e80,
        outs: &[(7, Out::Status), (14, Out::Status), (4, Out::T)],
        mask: 0xd5,
        post: None,
    },
    // `559d9f0184e15fe3`.
    Walk {
        head: 0x14a8,
        prelude: &[0xbf800000, 0x7e3e0228, 0xbe840308, 0xbe850b81, 0xbe8603c1, 0xbe8703ff, 0x890003ff],
        test: &[0xf1989f07, 0x00011f1f, 0x0d0e0b0f, 0x173b141c, 0x00001516],
        after: 0x20b8,
        after_word: 0x36162284,
        outs: &[(17, Out::Status), (24, Out::Status), (15, Out::T)],
        mask: 0xc0,
        post: None,
    },
    // `a1b20bc47e3c9597`.
    Walk {
        head: 0x908,
        prelude: &[0xbf800000, 0x7e3c025c, 0x7e3e0253, 0xbe800318, 0xbe810b81, 0xbe8203c1, 0xbe8303ff, 0x890003ff, 0x7e400337, 0x7e420336],
        test: &[0xf1989f07, 0x00001e1e, 0x12110c1b, 0x36100f0e, 0x00001f37],
        after: 0x1720,
        after_word: 0x7e2e0280,
        outs: &[(24, Out::Status), (25, Out::HitGroup)],
        mask: 0xa0,
        post: Some(Post { at: 0x1734, title: &[0x2c343283, 0x7e360280, 0x8702ff24, 0xffffff00, 0x8700ff25, 0x000000ff, 0x7e2e0280, 0xd6ff001a, 0x00023486, 0xd70f6a1a, 0x0000051a, 0x50383600, 0x7d8a3280, 0xd4c50000, 0x00023080, 0x383634b4, 0x8700006a, 0xdc308000, 0x167d001b, 0xbe803c00, 0xbf880013, 0x383634bc, 0x2c2e3083, 0x7e300280, 0x7e340280, 0xdc308000, 0x197d001b, 0xd6ff0017, 0x00022e86, 0xbf8c3f70, 0xd6ff0019, 0x00023288, 0xd70f6a17, 0x00022f19, 0x5030311a, 0x382e2eb0, 0xdc308000, 0x177d0017, 0xbf8c3f70, 0x2c2e2e88, 0xbefe0300, 0xbf8c3f70], ours: &[0x7e2c0319, 0x7e2e0280, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000] }),
    },
    // `a1b20bc47e3c9597`.
    Walk {
        head: 0x19a0,
        prelude: &[0xbf800000, 0x7e3a025d, 0xbe800318, 0xbe810b81, 0xbe8203c1, 0xbe8303ff, 0x890003ff, 0x7e3c0335, 0x7e3e0337, 0x7e400336],
        test: &[0xf1989f07, 0x00001d1d, 0x12110c15, 0x35100f0e, 0x00003736],
        after: 0x27a4,
        after_word: 0xbf800000,
        outs: &[(25, Out::Status), (21, Out::T)],
        mask: 0xa0,
        post: None,
    },
    // `a1b20bc47e3c9597`.
    Walk {
        head: 0x2d18,
        prelude: &[0xbf800000, 0x7e3e0257, 0x7e40024f, 0x7e44024e, 0xbe800314, 0xbe810b81, 0xbe8203c1, 0xbe8303ff, 0x890003ff, 0x7e420337],
        test: &[0xf1989f07, 0x00001f1f, 0x1312111c, 0x37100f0e, 0x00002220],
        after: 0x3b30,
        after_word: 0x7e300280,
        outs: &[(25, Out::Status), (26, Out::HitGroup)],
        mask: 0xa0,
        post: Some(Post { at: 0x3b44, title: &[0x2c363483, 0x7e380280, 0x8702ff50, 0xffffff00, 0x8700ff51, 0x000000ff, 0x7e300280, 0xd6ff001b, 0x00023686, 0xd70f6a1b, 0x0000051b, 0x503a3800, 0x7d8a3480, 0xd4c50000, 0x00023280, 0x383836b4, 0x8700006a, 0xdc308000, 0x177d001c, 0xbe803c00, 0xbf880013, 0x383836bc, 0x2c303283, 0x7e320280, 0x7e360280, 0xdc308000, 0x1a7d001c, 0xd6ff0018, 0x00023086, 0xbf8c3f70, 0xd6ff001a, 0x00023488, 0xd70f6a18, 0x0002311a, 0x5032331b, 0x383030b0, 0xdc308000, 0x187d0018, 0xbf8c3f70, 0x2c303088, 0xbefe0300, 0xbf8c3f70], ours: &[0x7e2e031a, 0x7e300280, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000] }),
    },
    // `a1b20bc47e3c9597`.
    Walk {
        head: 0x3db0,
        prelude: &[0xbf800000, 0x7e3c0256, 0x7e40024f, 0xbe800314, 0xbe810b81, 0xbe8203c1, 0xbe8303ff, 0x890003ff, 0x7e3e0336, 0x7e420337],
        test: &[0xf1989f07, 0x00001e1e, 0x13121116, 0x36100f0e, 0x00002037],
        after: 0x4bb4,
        after_word: 0xbf800000,
        outs: &[(26, Out::Status), (22, Out::T)],
        mask: 0xa0,
        post: None,
    },
    // `afeea48bbb9913ad`.
    Walk {
        head: 0x978,
        prelude: &[0xbf800000, 0x7e4e0243, 0x7e50023b, 0x7e52023d, 0x7e58023c, 0x7e5a023a, 0xbe9c0302, 0xbe9d0b81, 0xbe9e03c1, 0xbe9f03ff, 0x890003ff, 0x7e54033e],
        test: &[0xf1989f07, 0x00072727, 0x201e1824, 0x3e2c3f29, 0x00002d28],
        after: 0x15b8,
        after_word: 0x36104284,
        outs: &[(33, Out::Status), (35, Out::Status)],
        mask: 0x10,
        post: None,
    },
    // `b0f711280e298008`.
    Walk {
        head: 0x4828,
        prelude: &[0xbf800000, 0x7e4e0224, 0xbe840308, 0xbe850b81, 0xbe8603c1, 0xbe8703ff, 0x890003ff],
        test: &[0xf1989f07, 0x00012727, 0x48474611, 0x214b4a49, 0x00001618],
        after: 0x53d8,
        after_word: 0x7d8a2680,
        outs: &[(19, Out::Status), (35, Out::Status)],
        mask: 0xc0,
        post: None,
    },
    // `e8c962358d862e3f`.
    Walk {
        head: 0x908,
        prelude: &[0xbf800000, 0x7e480243, 0x7e4a022d, 0x7e4c0240, 0x7e4e024a, 0x7e50022f, 0x7e52022e, 0x7e54023f, 0xbe800318, 0xbe810b81, 0xbe8203c1, 0xbe8303ff, 0x890003ff],
        test: &[0xf1989f07, 0x00002424, 0x1d1a1121, 0x26272529, 0x0000282a],
        after: 0x1500,
        after_word: 0x36183e84,
        outs: &[(31, Out::Status), (32, Out::Status)],
        mask: 0x10,
        post: None,
    },
    // `e8c962358d862e3f`.
    Walk {
        head: 0x16d0,
        prelude: &[0xbf800000, 0x7e460255, 0xbe800318, 0xbe810b81, 0xbe8203c1, 0xbe8303ff, 0x890003ff],
        test: &[0xf1989f07, 0x00002323, 0x14131220, 0x1e100f0e, 0x0000191c],
        after: 0x24e0,
        after_word: 0x7e320280,
        outs: &[(26, Out::Status), (27, Out::HitGroup)],
        mask: 0xa0,
        post: Some(Post { at: 0x24f4, title: &[0x2c383683, 0x7e3a0280, 0x8702ff24, 0xffffff00, 0x8700ff25, 0x000000ff, 0x7e320280, 0xd6ff001c, 0x00023886, 0xd70f6a1c, 0x0000051c, 0x503c3a00, 0x7d8a3680, 0xd4c50000, 0x00023480, 0x383a38b4, 0x8700006a, 0xdc308000, 0x187d001d, 0xbe803c00, 0xbf880013, 0x383a38bc, 0x2c323483, 0x7e340280, 0x7e380280, 0xdc308000, 0x1b7d001d, 0xd6ff0019, 0x00023286, 0xbf8c3f70, 0xd6ff001b, 0x00023688, 0xd70f6a19, 0x0002331b, 0x5034351c, 0x383232b0, 0xdc308000, 0x197d0019, 0xbf8c3f70, 0x2c323288, 0xbefe0300, 0xbf8c3f70], ours: &[0x7e30031b, 0x7e320280, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000] }),
    },
    // `e8c962358d862e3f`.
    Walk {
        head: 0x2760,
        prelude: &[0xbf800000, 0x7e440256, 0xbe800318, 0xbe810b81, 0xbe8203c1, 0xbe8303ff, 0x890003ff],
        test: &[0xf1989f07, 0x00002222, 0x14131215, 0x1e100f0e, 0x00001a1b],
        after: 0x355c,
        after_word: 0xbf800000,
        outs: &[(29, Out::Status), (21, Out::T)],
        mask: 0xa0,
        post: None,
    },
];

fn word(code: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(code.get(at..at + 4)?.try_into().ok()?))
}

/// `v_mov_b32 v{dst}, v{src}`.
fn mov(dst: u8, src: u8) -> u32 {
    0x7e00_0200 | u32::from(dst) << 17 | (256 + u32::from(src))
}

/// Rewrites the walks `native` holds that are in [`WALKS`]: whether it rewrote any.
pub(super) fn rewrite(native: &mut NativeProgram) -> bool {
    if native.stage != HwStage::Cs {
        return false;
    }
    let code = &mut native.code;
    let mut any = false;
    for w in WALKS {
        let has = |code: &[u8], at: usize, words: &[u32]| words.iter().enumerate().all(|(k, &x)| word(code, at + 4 * k) == Some(x));
        let found = (w.head..w.after).step_by(4).any(|at| has(code, at, w.test))
            && word(code, w.after) == Some(w.after_word)
            && w.post.as_ref().is_none_or(|p| has(code, p.at, p.title));
        if !found {
            continue;
        }
        // The marker writes v[out..out+3]: status, distance, hit group.
        let out = (w.test[1] >> 8) as u8;
        let mut new: Vec<u32> = w.prelude.to_vec();
        new.extend(w.test);
        for &(dst, what) in w.outs {
            new.push(mov(dst, out + what as u8));
        }
        if 4 * new.len() > w.after - w.head {
            continue;
        }
        while 4 * new.len() < w.after - w.head {
            new.push(NOP);
        }
        let put = |code: &mut [u8], at: usize, words: &[u32]| {
            for (k, x) in words.iter().enumerate() {
                code[at + 4 * k..at + 4 * k + 4].copy_from_slice(&x.to_le_bytes());
            }
        };
        put(code, w.head, &new);
        if let Some(p) = &w.post {
            put(code, p.at, p.ours);
        }
        any = true;
    }
    any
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
