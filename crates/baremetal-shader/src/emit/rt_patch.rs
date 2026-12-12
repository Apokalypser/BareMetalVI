//! Native ray tracing (`BAREMETAL_RT_NATIVE=1`): a program's whole BVH walk replaced by one Metal
//! ray query. The walk's code, from its loop head to where its results are read, is rewritten
//! into the program's own node test for the top level (kept as the query's marker: `lower::bvh`
//! traces the ray instead of testing a node) and moves of the query's results into the registers
//! the code after the walk reads; the rest of the walk becomes `s_nop`s. Each walk is checked by
//! its instructions' words before it is rewritten; any mismatch leaves the program as it was.

use crate::native::{HwStage, NativeProgram};

const NOP: u32 = 0xbf80_0000;

/// One walk, as the generator wrote it (`~/victory-data/rt-walk-tools/gen3.py`): the title's
/// words it checks (the top-level node test first, the first word where the code after the walk
/// starts, code after it that is replaced), the words written over them, a range turned into
/// `s_nop`s, the marker (the node test the lowering turns into the ray query) and the instance
/// mask bits the walk tests itself.
///
/// The generator places the marker in one of two ways. At the loop head, behind the straight-line
/// code that sets up its operands (the loop is gone, so that code reads the first pass's values):
/// the rest of the walk becomes `s_nop`s. Or where the test is, when the loop computes the
/// operands itself (one test for both levels, a stack): the code before it runs as on the first
/// pass, and after the marker a branch leaves to where the walk exits (restoring the loop's exec
/// mask first unless the exit does). Either way the marker writes v[out..out+3] (status, distance,
/// hit group: contribution plus geometry index) and moves take them to the registers the code
/// after the walk reads; a hit group read from the title's nodes becomes a move.
struct Walk {
    title: &'static [(usize, &'static [u32])],
    ours: &'static [(usize, &'static [u32])],
    nops: Option<(usize, usize)>,
    marker: usize,
    mask: u8,
    /// The register holding the walk's own lower bound on hit distances (none: 0); the written
    /// test carries it in its inverse direction's first slot, which the query does not need.
    tmin: Option<u8>,
    /// Whether the code after it reads distance or hit group, so the closest hit is wanted.
    closest: bool,
}

/// What the ray query at a marker takes from its walk.
pub(super) struct Marker {
    pub mask: u8,
    pub tmin: Option<u8>,
    pub closest: bool,
}

/// Walks whose code after them reads at most hit status, distance and hit group index.
const WALKS: &[Walk] = &[
    // `0873f80dd84a3c5c`.
    Walk {
        title: &[(0x930, &[0xf19c9f07, 0x00002727, 0x17151228, 0x1816131a, 0x002b2a29]), (0xde0, &[0xbefe0309])],
        ours: &[(0x930, &[0xf19c9f07, 0x00002727, 0x17151228, 0x1816131a, 0x002b2a07, 0x7e1e0327, 0xbf820125])],
        nops: None,
        marker: 0x930,
        mask: 0x80,
        tmin: Some(7),
        closest: false,
    },
    // `0873f80dd84a3c5c`.
    Walk {
        title: &[(0x1180, &[0xf19c9f07, 0x00002323, 0x14120824, 0x19132c0c, 0x00272625]), (0x1630, &[0xbefe0305])],
        ours: &[(0x1180, &[0xf19c9f07, 0x00002323, 0x14120824, 0x19132c0c, 0x00272607, 0x7e1c0323, 0xbf820125])],
        nops: None,
        marker: 0x1180,
        mask: 0x40,
        tmin: Some(7),
        closest: false,
    },
    // `0873f80dd84a3c5c`.
    Walk {
        title: &[(0x18b0, &[0xf19c9f07, 0x00002323, 0x16150824, 0x2c191817, 0x00272625]), (0x1d70, &[0xbefe0305])],
        ours: &[(0x18b0, &[0xf19c9f07, 0x00002323, 0x16150824, 0x2c191817, 0x00272607, 0x7e1c0323, 0x7e1e0323, 0xbf820128])],
        nops: None,
        marker: 0x18b0,
        mask: 0x40,
        tmin: Some(7),
        closest: false,
    },
    // `17829ac71aab4e8d`.
    Walk {
        title: &[(0x9d4, &[0xf1989f07, 0x00002222, 0x1514131e, 0x23161211, 0x00002425]), (0x17d8, &[0x7e360280]), (0x17ec, &[0x2c3c3a83, 0x7e3e0280, 0x8701ff38, 0xffffff00, 0x8700ff39, 0x000000ff, 0x7e360280, 0xd6ff001e, 0x00023c86, 0xd70f6a1e, 0x0000031e, 0x50403e00, 0x7d8a3a80, 0xd4c50000, 0x00023880, 0x383e3cb4, 0x8700006a, 0xdc308000, 0x197d001f, 0xbe803c00, 0xbf880013, 0x383e3cbc, 0x2c363883, 0x7e380280, 0x7e3c0280, 0xdc308000, 0x1d7d001f, 0xd6ff001b, 0x00023686, 0xbf8c3f70, 0xd6ff001d, 0x00023a88, 0xd70f6a1b, 0x0002371d, 0x5038391e, 0x383636b0, 0xdc308000, 0x1b7d001b, 0xbf8c3f70, 0x2c363688, 0xbefe0300, 0xbf8c3f70])],
        ours: &[(0x970, &[0xbf800000, 0x7e44025e, 0x7e460247, 0x7e480245, 0x7e4a0246, 0xbe800310, 0xbe810b81, 0xbe8203c1, 0xbe8303ff, 0x890003ff, 0xf1989f07, 0x00002222, 0x1514131e, 0x19161211, 0x00002425, 0x7e380322, 0x7e3a0324]), (0x17ec, &[0x7e32031d, 0x7e360280, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000])],
        nops: Some((0x9b4, 0x17d8)),
        marker: 0x998,
        mask: 0xa0,
        tmin: Some(25),
        closest: true,
    },
    // `17829ac71aab4e8d`.
    Walk {
        title: &[(0x1afc, &[0xf1989f07, 0x00002121, 0x1514131a, 0x24161211, 0x00002223]), (0x28f0, &[0x36223884])],
        ours: &[(0x1a98, &[0xbf800000, 0x7e420251, 0x7e440246, 0x7e460247, 0x7e480248, 0xbe800310, 0xbe810b81, 0xbe8203c1, 0xbe8303ff, 0x890003ff, 0xf1989f07, 0x00002121, 0x1514131a, 0x18161211, 0x00002223, 0x7e380321, 0x7e340322])],
        nops: Some((0x1adc, 0x28f0)),
        marker: 0x1ac0,
        mask: 0xa0,
        tmin: Some(24),
        closest: true,
    },
    // `32ed072b9f845048`.
    Walk {
        title: &[(0x1c8, &[0xf1989f07, 0x00001111, 0x03020104, 0x080b0906, 0x00000c0a]), (0xcc8, &[0x7d8a0e80])],
        ours: &[(0x170, &[0xbf800000, 0x7e220220, 0xbe800304, 0xbe810b81, 0xbe8203c1, 0xbe8303ff, 0x890003ff, 0xf1989f07, 0x00001111, 0x03020104, 0x080b0906, 0x00000c0a, 0x7e0e0311, 0x7e1c0311, 0x7e080312])],
        nops: Some((0x1ac, 0xcc8)),
        marker: 0x18c,
        mask: 0xd5,
        tmin: None,
        closest: true,
    },
    // `559d9f0184e15fe3`.
    Walk {
        title: &[(0x1500, &[0xf1989f07, 0x00011f1f, 0x0d0e0b0f, 0x173b141c, 0x00001516]), (0x20b8, &[0x36162284])],
        ours: &[(0x14a8, &[0xbf800000, 0x7e3e0228, 0xbe840308, 0xbe850b81, 0xbe8603c1, 0xbe8703ff, 0x890003ff, 0xf1989f07, 0x00011f1f, 0x0d0e0b0f, 0x173b141c, 0x00001516, 0x7e22031f, 0x7e30031f, 0x7e1e0320])],
        nops: Some((0x14e4, 0x20b8)),
        marker: 0x14c4,
        mask: 0xc0,
        tmin: None,
        closest: true,
    },
    // `a1b20bc47e3c9597`.
    Walk {
        title: &[(0x96c, &[0xf1989f07, 0x00001e1e, 0x12110c1b, 0x36100f0e, 0x00001f37]), (0x1720, &[0x7e2e0280]), (0x1734, &[0x2c343283, 0x7e360280, 0x8702ff24, 0xffffff00, 0x8700ff25, 0x000000ff, 0x7e2e0280, 0xd6ff001a, 0x00023486, 0xd70f6a1a, 0x0000051a, 0x50383600, 0x7d8a3280, 0xd4c50000, 0x00023080, 0x383634b4, 0x8700006a, 0xdc308000, 0x167d001b, 0xbe803c00, 0xbf880013, 0x383634bc, 0x2c2e3083, 0x7e300280, 0x7e340280, 0xdc308000, 0x197d001b, 0xd6ff0017, 0x00022e86, 0xbf8c3f70, 0xd6ff0019, 0x00023288, 0xd70f6a17, 0x00022f19, 0x5030311a, 0x382e2eb0, 0xdc308000, 0x177d0017, 0xbf8c3f70, 0x2c2e2e88, 0xbefe0300, 0xbf8c3f70])],
        ours: &[(0x908, &[0xbf800000, 0x7e3c025c, 0x7e3e0253, 0xbe800318, 0xbe810b81, 0xbe8203c1, 0xbe8303ff, 0x890003ff, 0x7e400337, 0x7e420336, 0xf1989f07, 0x00001e1e, 0x12110c1b, 0x16100f0e, 0x00001f37, 0x7e30031e, 0x7e320320]), (0x1734, &[0x7e2c0319, 0x7e2e0280, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000])],
        nops: Some((0x94c, 0x1720)),
        marker: 0x930,
        mask: 0xa0,
        tmin: Some(22),
        closest: true,
    },
    // `a1b20bc47e3c9597`.
    Walk {
        title: &[(0x1a04, &[0xf1989f07, 0x00001d1d, 0x12110c15, 0x35100f0e, 0x00003736]), (0x27a4, &[0xbf800000])],
        ours: &[(0x19a0, &[0xbf800000, 0x7e3a025d, 0xbe800318, 0xbe810b81, 0xbe8203c1, 0xbe8303ff, 0x890003ff, 0x7e3c0335, 0x7e3e0337, 0x7e400336, 0xf1989f07, 0x00001d1d, 0x12110c15, 0x14100f0e, 0x00003736, 0x7e32031d, 0x7e2a031e])],
        nops: Some((0x19e4, 0x27a4)),
        marker: 0x19c8,
        mask: 0xa0,
        tmin: Some(20),
        closest: true,
    },
    // `a1b20bc47e3c9597`.
    Walk {
        title: &[(0x2d7c, &[0xf1989f07, 0x00001f1f, 0x1312111c, 0x37100f0e, 0x00002220]), (0x3b30, &[0x7e300280]), (0x3b44, &[0x2c363483, 0x7e380280, 0x8702ff50, 0xffffff00, 0x8700ff51, 0x000000ff, 0x7e300280, 0xd6ff001b, 0x00023686, 0xd70f6a1b, 0x0000051b, 0x503a3800, 0x7d8a3480, 0xd4c50000, 0x00023280, 0x383836b4, 0x8700006a, 0xdc308000, 0x177d001c, 0xbe803c00, 0xbf880013, 0x383836bc, 0x2c303283, 0x7e320280, 0x7e360280, 0xdc308000, 0x1a7d001c, 0xd6ff0018, 0x00023086, 0xbf8c3f70, 0xd6ff001a, 0x00023488, 0xd70f6a18, 0x0002311a, 0x5032331b, 0x383030b0, 0xdc308000, 0x187d0018, 0xbf8c3f70, 0x2c303088, 0xbefe0300, 0xbf8c3f70])],
        ours: &[(0x2d18, &[0xbf800000, 0x7e3e0257, 0x7e40024f, 0x7e44024e, 0xbe800314, 0xbe810b81, 0xbe8203c1, 0xbe8303ff, 0x890003ff, 0x7e420337, 0xf1989f07, 0x00001f1f, 0x1312111c, 0x17100f0e, 0x00002220, 0x7e32031f, 0x7e340321]), (0x3b44, &[0x7e2e031a, 0x7e300280, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000])],
        nops: Some((0x2d5c, 0x3b30)),
        marker: 0x2d40,
        mask: 0xa0,
        tmin: Some(23),
        closest: true,
    },
    // `a1b20bc47e3c9597`.
    Walk {
        title: &[(0x3e14, &[0xf1989f07, 0x00001e1e, 0x13121116, 0x36100f0e, 0x00002037]), (0x4bb4, &[0xbf800000])],
        ours: &[(0x3db0, &[0xbf800000, 0x7e3c0256, 0x7e40024f, 0xbe800314, 0xbe810b81, 0xbe8203c1, 0xbe8303ff, 0x890003ff, 0x7e3e0336, 0x7e420337, 0xf1989f07, 0x00001e1e, 0x13121116, 0x15100f0e, 0x00002037, 0x7e34031e, 0x7e2c031f])],
        nops: Some((0x3df4, 0x4bb4)),
        marker: 0x3dd8,
        mask: 0xa0,
        tmin: Some(21),
        closest: true,
    },
    // `afeea48bbb9913ad`.
    Walk {
        title: &[(0x9e4, &[0xf1989f07, 0x00072727, 0x201e1824, 0x3e2c3f29, 0x00002d28]), (0x15b8, &[0x36104284])],
        ours: &[(0x978, &[0xbf800000, 0x7e4e0243, 0x7e50023b, 0x7e52023d, 0x7e58023c, 0x7e5a023a, 0xbe9c0302, 0xbe9d0b81, 0xbe9e03c1, 0xbe9f03ff, 0x890003ff, 0x7e54033e, 0xf1989f07, 0x00072727, 0x201e1824, 0x3e2c3f29, 0x00002d28, 0x7e420327, 0x7e460327])],
        nops: Some((0x9c4, 0x15b8)),
        marker: 0x9a8,
        mask: 0x10,
        tmin: None,
        closest: false,
    },
    // `b0f711280e298008`.
    Walk {
        title: &[(0x1b08, &[0xf1989f07, 0x00022e44, 0x48474628, 0x4c4b4a49, 0x00004e4d]), (0x2660, &[0x36444684])],
        ours: &[(0x1ab0, &[0xbf800000, 0x7e880246, 0xbe880306, 0xbe890b81, 0xbe8a03c1, 0xbe8b03ff, 0x890003ff, 0xf1989f07, 0x00022e44, 0x48474628, 0x4f4b4a49, 0x00004e4d, 0x7e46032e, 0x7e4e032e])],
        nops: Some((0x1ae8, 0x2660)),
        marker: 0x1acc,
        mask: 0xc0,
        tmin: Some(79),
        closest: false,
    },
    // `b0f711280e298008`.
    Walk {
        title: &[(0x2860, &[0xf1989f07, 0x00022d2d, 0x48474621, 0x284b4a49, 0x00002627]), (0x33b0, &[0x362e4684])],
        ours: &[(0x2808, &[0xbf800000, 0x7e5a024d, 0xbe88030c, 0xbe890b81, 0xbe8a03c1, 0xbe8b03ff, 0x890003ff, 0xf1989f07, 0x00022d2d, 0x48474621, 0x204b4a49, 0x00002627, 0x7e46032d, 0x7e4a032d])],
        nops: Some((0x2840, 0x33b0)),
        marker: 0x2824,
        mask: 0xc0,
        tmin: Some(32),
        closest: false,
    },
    // `b0f711280e298008`.
    Walk {
        title: &[(0x3b50, &[0xf1989f07, 0x00012844, 0x4847464f, 0x4c4b4a49, 0x00004e4d]), (0x46a8, &[0x7d8a2680])],
        ours: &[(0x3af8, &[0xbf800000, 0x7e880225, 0xbe840308, 0xbe850b81, 0xbe8603c1, 0xbe8703ff, 0x890003ff, 0xf1989f07, 0x00012844, 0x4847464f, 0x124b4a49, 0x00004e4d, 0x7e260328, 0x7e480328])],
        nops: Some((0x3b30, 0x46a8)),
        marker: 0x3b14,
        mask: 0xc0,
        tmin: Some(18),
        closest: false,
    },
    // `b0f711280e298008`.
    Walk {
        title: &[(0x4880, &[0xf1989f07, 0x00012727, 0x48474611, 0x214b4a49, 0x00001618]), (0x53d8, &[0x7d8a2680])],
        ours: &[(0x4828, &[0xbf800000, 0x7e4e0224, 0xbe840308, 0xbe850b81, 0xbe8603c1, 0xbe8703ff, 0x890003ff, 0xf1989f07, 0x00012727, 0x48474611, 0x104b4a49, 0x00001618, 0x7e260327, 0x7e460327])],
        nops: Some((0x4860, 0x53d8)),
        marker: 0x4844,
        mask: 0xc0,
        tmin: Some(16),
        closest: false,
    },
    // `e8c962358d862e3f`.
    Walk {
        title: &[(0x978, &[0xf1989f07, 0x00002424, 0x1d1a1121, 0x26272529, 0x0000282a]), (0x1500, &[0x36183e84])],
        ours: &[(0x908, &[0xbf800000, 0x7e480243, 0x7e4a022d, 0x7e4c0240, 0x7e4e024a, 0x7e50022f, 0x7e52022e, 0x7e54023f, 0xbe800318, 0xbe810b81, 0xbe8203c1, 0xbe8303ff, 0x890003ff, 0xf1989f07, 0x00002424, 0x1d1a1121, 0x26272529, 0x0000282a, 0x7e3e0324, 0x7e400324])],
        nops: Some((0x958, 0x1500)),
        marker: 0x93c,
        mask: 0x10,
        tmin: None,
        closest: false,
    },
    // `e8c962358d862e3f`.
    Walk {
        title: &[(0x1728, &[0xf1989f07, 0x00002323, 0x14131220, 0x1e100f0e, 0x0000191c]), (0x24e0, &[0x7e320280]), (0x24f4, &[0x2c383683, 0x7e3a0280, 0x8702ff24, 0xffffff00, 0x8700ff25, 0x000000ff, 0x7e320280, 0xd6ff001c, 0x00023886, 0xd70f6a1c, 0x0000051c, 0x503c3a00, 0x7d8a3680, 0xd4c50000, 0x00023480, 0x383a38b4, 0x8700006a, 0xdc308000, 0x187d001d, 0xbe803c00, 0xbf880013, 0x383a38bc, 0x2c323483, 0x7e340280, 0x7e380280, 0xdc308000, 0x1b7d001d, 0xd6ff0019, 0x00023286, 0xbf8c3f70, 0xd6ff001b, 0x00023688, 0xd70f6a19, 0x0002331b, 0x5034351c, 0x383232b0, 0xdc308000, 0x197d0019, 0xbf8c3f70, 0x2c323288, 0xbefe0300, 0xbf8c3f70])],
        ours: &[(0x16d0, &[0xbf800000, 0x7e460255, 0xbe800318, 0xbe810b81, 0xbe8203c1, 0xbe8303ff, 0x890003ff, 0xf1989f07, 0x00002323, 0x14131220, 0x18100f0e, 0x0000191c, 0x7e340323, 0x7e360325]), (0x24f4, &[0x7e30031b, 0x7e320280, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000, 0xbf800000])],
        nops: Some((0x1708, 0x24e0)),
        marker: 0x16ec,
        mask: 0xa0,
        tmin: Some(24),
        closest: true,
    },
    // `e8c962358d862e3f`.
    Walk {
        title: &[(0x27b8, &[0xf1989f07, 0x00002222, 0x14131215, 0x1e100f0e, 0x00001a1b]), (0x355c, &[0xbf800000])],
        ours: &[(0x2760, &[0xbf800000, 0x7e440256, 0xbe800318, 0xbe810b81, 0xbe8203c1, 0xbe8303ff, 0x890003ff, 0xf1989f07, 0x00002222, 0x14131215, 0x17100f0e, 0x00001a1b, 0x7e3a0322, 0x7e2a0323])],
        nops: Some((0x2798, 0x355c)),
        marker: 0x277c,
        mask: 0xa0,
        tmin: Some(23),
        closest: true,
    },
];

fn word(code: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(code.get(at..at + 4)?.try_into().ok()?))
}

/// Rewrites the walks `native` holds that are in [`WALKS`] (all their words as the generator saw
/// them): whether it rewrote any.
pub(super) fn rewrite(native: &mut NativeProgram) -> bool {
    if native.stage != HwStage::Cs {
        return false;
    }
    let code = &mut native.code;
    let mut any = false;
    for w in WALKS {
        let has = |code: &[u8], at: usize, words: &[u32]| words.iter().enumerate().all(|(k, &x)| word(code, at + 4 * k) == Some(x));
        if !w.title.iter().all(|&(at, words)| has(code, at, words)) {
            continue;
        }
        for &(at, words) in w.ours {
            for (k, x) in words.iter().enumerate() {
                code[at + 4 * k..at + 4 * k + 4].copy_from_slice(&x.to_le_bytes());
            }
        }
        if let Some((from, to)) = w.nops {
            for at in (from..to).step_by(4) {
                code[at..at + 4].copy_from_slice(&NOP.to_le_bytes());
            }
        }
        any = true;
    }
    any
}

/// The walk whose marker is the instruction at `at` of `code`, if it is one.
pub(super) fn marker(code: &[u8], at: usize) -> Option<Marker> {
    WALKS
        .iter()
        .find(|w| w.marker == at && w.title.first().is_some_and(|&(_, test)| test[..2].iter().enumerate().all(|(k, &x)| word(code, at + 4 * k) == Some(x))))
        .map(|w| Marker { mask: w.mask, tmin: w.tmin, closest: w.closest })
}

#[cfg(test)]
mod tests {
    #[test]
    fn each_marker_is_the_test_in_place_or_written_at_the_head() {
        for w in super::WALKS {
            let (test_at, test) = w.title[0];
            let (at, words) = w.ours[0];
            let written = w.marker >= at && words.get((w.marker - at) / 4..).is_some_and(|x| x.starts_with(&test[..2]));
            assert!(w.marker == test_at || written, "marker {:#x}", w.marker);
        }
    }
}
