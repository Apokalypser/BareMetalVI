//! Inline ray queries (`RayQuery`, SM 6.5 `dx.op.rayQuery_*`) for native Metal ray tracing: the
//! Metal Shader Converter turns them into Metal intersection queries on an acceleration structure
//! whose header sits in a descriptor-heap slot (`IRDescriptorTableSetAccelerationStructure`).

use super::bitcode::{Attr, Term, V};
use super::shader::Shader;

/// `RAY_FLAG_FORCE_OPAQUE`.
pub const RAY_FORCE_OPAQUE: u32 = 0x1;
/// `RAY_FLAG_ACCEPT_FIRST_HIT_AND_END_SEARCH`.
pub const RAY_FIRST_HIT: u32 = 0x4;
/// `RAY_FLAG_CULL_BACK_FACING_TRIANGLES`.
pub const RAY_CULL_BACK: u32 = 0x10;
/// `RAY_FLAG_CULL_FRONT_FACING_TRIANGLES`.
pub const RAY_CULL_FRONT: u32 = 0x20;

/// What a committed opaque query found.
pub(crate) struct Committed {
    /// `COMMITTED_NOTHING` 0, `COMMITTED_TRIANGLE_HIT` 1.
    pub status: V,
    pub t: V,
    pub primitive: V,
    pub geometry: V,
    pub instance_index: V,
    /// The instance's own ID (`InstanceID()`, Metal's user ID).
    pub instance_id: V,
}

impl Shader {
    /// Traces one opaque ray through the structure `as_handle` (`flags` | force opaque, `mask`) and
    /// returns what it committed. With opaque geometry one `Proceed` finishes the search.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn ray_query_opaque(
        &mut self,
        block: usize,
        as_handle: V,
        flags: u32,
        mask: V,
        origin: [V; 3],
        t_min: V,
        dir: [V; 3],
        t_max: V,
    ) -> Committed {
        let (i1, i32, f32, void) = (self.t.i1, self.t.i32, self.t.f32, self.t.void);
        let flags = flags | RAY_FORCE_OPAQUE;
        let cf = self.m.i32(flags);
        let rq = self.op(block, "allocateRayQuery", Attr::NoUnwind, i32, 178, &[cf]);
        let rf = self.m.i32(flags);
        let mut args = vec![rq, as_handle, rf, mask];
        args.extend(origin);
        args.push(t_min);
        args.extend(dir);
        args.push(t_max);
        self.op(block, "rayQuery_TraceRayInline", Attr::NoUnwind, void, 179, &args);
        self.op(block, "rayQuery_Proceed.i1", Attr::NoUnwind, i1, 180, &[rq]);
        let scalar_i = |s: &mut Self, op| s.op(block, "rayQuery_StateScalar.i32", Attr::ReadOnly, i32, op, &[rq]);
        let status = scalar_i(self, 184);
        let primitive = scalar_i(self, 210);
        let geometry = scalar_i(self, 209);
        let instance_index = scalar_i(self, 207);
        let instance_id = scalar_i(self, 208);
        let t = self.op(block, "rayQuery_StateScalar.f32", Attr::ReadOnly, f32, 200, &[rq]);
        Committed { status, t, primitive, geometry, instance_index, instance_id }
    }
}

/// A compute program (32 threads) for checking the path on the GPU: thread n reads its ray from
/// the raw buffer at heap index 1 (`origin xyz, t_min, direction xyz, t_max`, 32 bytes), traces it
/// through the structure at heap index 0 with `flags` and writes `status, t, primitive, geometry`
/// to the raw UAV at heap index 2 (16 bytes per thread).
pub fn ray_query_probe(flags: u32) -> Vec<u8> {
    let mut s = Shader::new(false);
    s.threads = Some([32, 1, 1]);
    let b = s.entry;
    let (i32t, res_ret, void) = (s.t.i32, s.t.res_ret, s.t.void);
    let (zero, one, two) = (s.m.i32(0), s.m.i32(1), s.m.i32(2));
    let as_handle = s.heap_handle(b, zero, false, false, (16, 0));
    let rays = s.heap_handle(b, one, false, false, (11, 0));
    let out = s.heap_handle(b, two, false, false, (11 | 0x1000, 0));
    let tid = s.op(b, "threadId.i32", Attr::ReadNone, i32t, 93, &[zero]);
    let c32 = s.m.i32(32);
    let at = s.m.bin(b, super::bitcode::Bin::Mul, tid, c32);
    let undef = s.m.undef(i32t);
    let (mask4, align) = (s.m.i8(15), s.m.i32(4));
    let mut ray = Vec::new();
    for half in 0..2u32 {
        let off = s.m.i32(16 * half);
        let a = s.m.bin(b, super::bitcode::Bin::Add, at, off);
        let r = s.op(b, "rawBufferLoad.f32", Attr::ReadOnly, res_ret, 139, &[rays, a, undef, mask4, align]);
        for i in 0..4 {
            ray.push(s.m.extract(b, r, i));
        }
    }
    let mask = s.m.i32(0xFF);
    let c = s.ray_query_opaque(b, as_handle, flags, mask, [ray[0], ray[1], ray[2]], ray[3], [ray[4], ray[5], ray[6]], ray[7]);
    let c16 = s.m.i32(16);
    let at = s.m.bin(b, super::bitcode::Bin::Mul, tid, c16);
    let t_bits = s.m.cast(b, super::bitcode::Cast::Bitcast, c.t, i32t);
    s.op(
        b,
        "rawBufferStore.i32",
        Attr::NoUnwind,
        void,
        140,
        &[out, at, undef, c.status, t_bits, c.primitive, c.geometry, mask4, align],
    );
    let _ = c.instance_index;
    s.m.terminate(b, Term::Ret);
    s.finish()
}
