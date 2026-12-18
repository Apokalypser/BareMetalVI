//! Native ray tracing: bottom-level Metal structures built where the title builds its own, kept by
//! the console structure's address for the top-level builds that name it.

use super::Order;
use crate::metal::{Buffer, Metal};
use baremetal_backend::resources::RtBuild;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSArray;
use objc2_metal::*;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

type Structure = Retained<ProtocolObject<dyn MTLAccelerationStructure>>;

/// The structures by console address (and the index buffers their builds read).
struct Kept(HashMap<u64, (Structure, Retained<ProtocolObject<dyn MTLBuffer>>)>);
// SAFETY: Metal objects may be used from any thread; the map is only reached under its lock.
unsafe impl Send for Kept {}

static KEPT: Mutex<Option<Kept>> = Mutex::new(None);

/// Top-level structure slots the ray programs bind ([`binding_addresses`]).
pub const SLOTS: usize = 8;

/// What every structure and the ray programs share: the residency set all structures join, the
/// table the programs read (the slots' console addresses, `SLOTS` `u64`s, then a 64-byte header
/// per slot, `IRRaytracingAccelerationStructureGPUHeader`), the zeroed instance contributions the
/// headers name, and the queues the set is attached to.
struct Shared {
    set: Retained<ProtocolObject<dyn MTLResidencySet>>,
    table: Retained<ProtocolObject<dyn MTLBuffer>>,
    contributions: Retained<ProtocolObject<dyn MTLBuffer>>,
    slots: [u64; SLOTS],
    queues: Vec<usize>,
}
// SAFETY: Metal objects may be used from any thread; reached only under its lock.
unsafe impl Send for Shared {}
static SHARED: Mutex<Option<Shared>> = Mutex::new(None);

fn shared<R>(f: impl FnOnce(&mut Shared) -> R) -> Result<R, String> {
    let mut g = SHARED.lock().map_err(|_| "poisoned")?;
    if g.is_none() {
        let dev = MTLCreateSystemDefaultDevice().ok_or("no device")?;
        let set = dev.newResidencySetWithDescriptor_error(&MTLResidencySetDescriptor::new()).map_err(|e| e.localizedDescription().to_string())?;
        let opts = MTLResourceOptions::StorageModeShared;
        let table = dev.newBufferWithLength_options(8 * SLOTS + 64 * SLOTS, opts).ok_or("no table")?;
        // shortcut: 65536 instances' contributions at most; bigger structures read past it.
        let contributions = dev.newBufferWithLength_options(4 * 65536, opts).ok_or("no contributions")?;
        set.addAllocation(ProtocolObject::from_ref(&*table));
        set.addAllocation(ProtocolObject::from_ref(&*contributions));
        set.commit();
        *g = Some(Shared { set, table, contributions, slots: [0; SLOTS], queues: Vec::new() });
    }
    Ok(f(g.as_mut().ok_or("no shared state")?))
}

/// The GPU addresses the ray programs' root arguments take: the table, then each slot's header.
pub fn binding_addresses() -> Option<[u64; 1 + SLOTS]> {
    shared(|s| {
        let base = s.table.gpuAddress();
        let mut a = [base; 1 + SLOTS];
        for (k, x) in a.iter_mut().skip(1).enumerate() {
            *x = base + 8 * SLOTS as u64 + 64 * k as u64;
        }
        a
    })
    .ok()
}

/// The structure kept for `at` in `map` if it holds `size` bytes, else a new one, made resident.
fn structure_for(dev: &ProtocolObject<dyn MTLDevice>, map: &Mutex<Option<Kept>>, at: u64, size: usize) -> Result<(Structure, bool), String> {
    let kept = map.lock().ok().and_then(|m| m.as_ref().and_then(|m| m.0.get(&at).map(|k| k.0.clone())));
    if let Some(s) = kept.filter(|s| s.size() >= size) {
        return Ok((s, false));
    }
    let s = dev.newAccelerationStructureWithSize(size).ok_or("no structure")?;
    // shortcut: a structure outgrown stays in the set (and memory); it is rare after the first builds.
    shared(|sh| {
        sh.set.addAllocation(ProtocolObject::from_ref(&*s));
        sh.set.commit();
    })?;
    Ok((s, true))
}

/// Attaches the structures' residency set to the queue of `cb` (once per queue).
fn attach(cb: &ProtocolObject<dyn MTLCommandBuffer>) -> Result<(), String> {
    let q = cb.commandQueue();
    let key = Retained::as_ptr(&q) as *const u8 as usize;
    shared(|sh| {
        if !sh.queues.contains(&key) {
            q.addResidencySet(&sh.set);
            sh.queues.push(key);
        }
    })
}

/// Puts the top-level structure `s` for the console structure `at` into its slot (the first free
/// one when it has none): its address in the table, its header. The header's unused `u32` at +48
/// holds `nodes`: where the title's instance nodes start, in its node pointer's 8-byte units (the
/// records the build read are those nodes, in instance order).
fn publish(at: u64, s: &Structure, nodes: u32) -> Result<(), String> {
    shared(|sh| {
        let k = match sh.slots.iter().position(|&x| x == at) {
            Some(k) => k,
            None => {
                let Some(k) = sh.slots.iter().position(|&x| x == 0) else {
                    return Err("all structure slots taken".to_string());
                };
                k
            }
        };
        let base = sh.table.contents().as_ptr().cast::<u64>();
        // SAFETY: the table holds SLOTS addresses and SLOTS 64-byte headers.
        unsafe {
            let header = base.add(SLOTS + 8 * k);
            header.write(super::resource_id(s.gpuResourceID()));
            header.add(1).write(sh.contributions.gpuAddress());
            header.add(6).cast::<u32>().write(nodes);
            base.add(k).write(at);
        }
        sh.slots[k] = at;
        Ok(())
    })?
}
/// Top-level structures by console address, with the instance descriptors they were built from.
static TOP: Mutex<Option<Kept>> = Mutex::new(None);
static TOP_BUILT: AtomicU64 = AtomicU64::new(0);

/// The top-level structure built for the console structure at `at`, if any.
pub fn top_at(at: u64) -> Option<Structure> {
    TOP.lock().ok()?.as_ref()?.0.get(&at).map(|k| k.0.clone())
}

/// Turns the title's instance records into Metal's indirect instance descriptors (72 bytes):
/// the record's 3x4 row-major matrix becomes four columns, its BLAS (address >> 8 at +60) the
/// resource ID found in `table` (sorted address, ID pairs), its top byte at +48 the mask, the
/// culling bits of its flags (top byte at +52, D3D12's and Metal's values alike). An
/// instance whose BLAS has no Metal structure keeps the first one with mask 0.
const CONVERT: &str = r#"
#include <metal_stdlib>
using namespace metal;
kernel void convert(device const uint *rec [[buffer(0)]], device uint *out [[buffer(1)]],
                    device const ulong *table [[buffer(2)]], constant uint &n [[buffer(3)]],
                    constant uint &count [[buffer(4)]], uint i [[thread_position_in_grid]]) {
    if (i >= count) return;
    device const uint *r = rec + 32 * i;
    device uint *o = out + 18 * i;
    for (uint c = 0; c < 4; c++)
        for (uint row = 0; row < 3; row++)
            o[3 * c + row] = r[4 * row + c];
    ulong blas = ulong(r[15]) << 8;
    uint lo = 0, hi = n;
    while (lo < hi) { uint mid = (lo + hi) / 2; if (table[2 * mid] < blas) lo = mid + 1; else hi = mid; }
    bool found = blas != 0 && lo < n && table[2 * lo] == blas;
    ulong id = found ? table[2 * lo + 1] : table[1];
    o[12] = 4 | ((r[13] >> 24) & 3);         // opaque; the record's culling off, front counter-clockwise
    o[13] = found ? (r[12] >> 24) : 0;       // mask
    o[14] = 0;                               // intersection function table offset
    // The user ID is the hit group contribution (what the walks add a geometry index to); the
    // rest of the record they read through the instance node pointer the query derives.
    o[15] = r[13] & 0xffffff;                // user ID
    o[16] = uint(id); o[17] = uint(id >> 32);
}
"#;

struct Convert(Retained<ProtocolObject<dyn MTLComputePipelineState>>);
// SAFETY: a pipeline state may be used from any thread.
unsafe impl Send for Convert {}
static CONVERTER: Mutex<Option<Result<Convert, String>>> = Mutex::new(None);
static BUILT: AtomicU64 = AtomicU64::new(0);
static REFITTED: AtomicU64 = AtomicU64::new(0);
/// Per bottom-level structure (console address): each geometry's index count when it was last
/// fully built, and the refits since. A build with the same triangles refits it instead.
static REFIT: Mutex<Option<HashMap<u64, (Vec<usize>, u32)>>> = Mutex::new(None);
/// Refits in a row before a full build again: a refit keeps the tree of the old positions, which
/// traces slower the more the geometry has moved since (the hits are exact either way).
const REFITS_MAX: u32 = 30;
static TRIANGLES: AtomicU64 = AtomicU64::new(0);

/// The bottom-level structure built for the console structure at `at`, if any.
pub fn structure_at(at: u64) -> Option<Structure> {
    KEPT.lock().ok()?.as_ref()?.0.get(&at).map(|k| k.0.clone())
}

/// Bottom-level refits made (builds with the triangles of the structure's last full build).
pub fn refits() -> u64 {
    REFITTED.load(Relaxed)
}

/// Structures kept, builds made, triangles built; top-level structures kept and built.
pub fn counts() -> (usize, u64, u64, usize, u64) {
    let kept = KEPT.lock().ok().and_then(|k| k.as_ref().map(|k| k.0.len())).unwrap_or(0);
    let top = TOP.lock().ok().and_then(|k| k.as_ref().map(|k| k.0.len())).unwrap_or(0);
    (kept, BUILT.load(Relaxed), TRIANGLES.load(Relaxed), top, TOP_BUILT.load(Relaxed))
}

impl Metal {
    /// Encodes the build of `b` into `cb` (no encoder open on it), ordered after the passes before.
    pub(super) fn encode_rt_build(
        &self,
        cb: &ProtocolObject<dyn MTLCommandBuffer>,
        b: &RtBuild<Rc<Buffer>>,
        order: Option<&Order<'_>>,
    ) {
        self.encode_rt_build_into(cb, b, order, None);
    }

    /// Encodes the bottom-level builds `bs` into one encoder on `cb` (no encoder open on it),
    /// ordered after the passes before: an encoder of its own costs a build 150-190 µs of GPU time
    /// whatever its size, and builds of distinct structures may run side by side in one. No two of
    /// `bs` build the same structure.
    pub(super) fn encode_rt_builds(
        &self,
        cb: &ProtocolObject<dyn MTLCommandBuffer>,
        bs: &[&RtBuild<Rc<Buffer>>],
        order: Option<&Order<'_>>,
    ) {
        if let [b] = bs {
            return self.encode_rt_build(cb, b, order);
        }
        let enc = match attach(cb).and_then(|()| self.accel_encoder(cb, "group")) {
            Ok(e) => e,
            Err(e) => return tracing::warn!(error = %e, "rt: structure builds were left out"),
        };
        if let Some(o) = order {
            o.wait_accel(&enc);
        }
        for b in bs {
            self.encode_rt_build_into(cb, b, order, Some(&enc));
        }
        if let Some(o) = order {
            o.update_accel(&enc);
        }
        enc.endEncoding();
    }

    fn encode_rt_build_into(
        &self,
        cb: &ProtocolObject<dyn MTLCommandBuffer>,
        b: &RtBuild<Rc<Buffer>>,
        order: Option<&Order<'_>>,
        shared: Option<&ProtocolObject<dyn MTLAccelerationStructureCommandEncoder>>,
    ) {
        if let Err(e) = self.try_rt_build(cb, b, order, shared) {
            static SAID: AtomicU64 = AtomicU64::new(0);
            if SAID.fetch_add(1, Relaxed) < 8 {
                tracing::warn!(structure = format_args!("{:#x}", b.structure), error = %e, "rt: a structure build was left out");
            }
        }
    }

    fn try_rt_build(
        &self,
        cb: &ProtocolObject<dyn MTLCommandBuffer>,
        b: &RtBuild<Rc<Buffer>>,
        order: Option<&Order<'_>>,
        shared: Option<&ProtocolObject<dyn MTLAccelerationStructureCommandEncoder>>,
    ) -> Result<(), String> {
        if let Some((records, at, count)) = &b.instances {
            return self.try_tlas_build(cb, b.structure, records, *at, *count, order);
        }
        let total: usize = b.geometries.iter().map(|g| g.indices.len()).sum();
        if total == 0 {
            return Err("no triangles".into());
        }
        // One index buffer for the build: each geometry's triangles at its own offset.
        let counts: Vec<usize> = b.geometries.iter().map(|g| g.indices.len()).collect();
        // The title rebuilds most structures each frame from the same triangles (moved vertices):
        // those are refitted in place, with the index buffer they were built from.
        let reuse = self.refittable(b, &counts, total);
        let index = match &reuse {
            Some((_, index)) => index.clone(),
            None => {
                // Copied a geometry at a time, not a byte at a time: dozens of builds a frame come through here.
                let index = self.dev.newBufferWithLength_options(4 * total, MTLResourceOptions::StorageModeShared).ok_or("no index buffer")?;
                let mut to = index.contents().as_ptr().cast::<u32>();
                for g in &b.geometries {
                    // SAFETY: the buffer holds `total` indices, the sum of the geometries'; the target is
                    // little-endian, as the index type wants.
                    unsafe {
                        std::ptr::copy_nonoverlapping(g.indices.as_ptr(), to, g.indices.len());
                        to = to.add(g.indices.len());
                    }
                }
                index
            }
        };
        let mut descs = Vec::new();
        let mut at = 0usize;
        for g in &b.geometries {
            let d = MTLAccelerationStructureTriangleGeometryDescriptor::descriptor();
            let offset = (g.vertex_at as usize).checked_sub(g.vertices.base as usize).ok_or("vertices before their buffer")?;
            d.setVertexBuffer(Some(&g.vertices.buf));
            // SAFETY: the offset and stride address the geometry's vertices inside the buffer.
            unsafe {
                d.setVertexBufferOffset(offset);
                d.setIndexBufferOffset(at);
            }
            d.setVertexStride(g.stride as usize);
            d.setVertexFormat(MTLAttributeFormat::Float3);
            d.setIndexBuffer(Some(&index));
            d.setIndexType(MTLIndexType::UInt32);
            d.setTriangleCount(g.indices.len() / 3);
            d.setOpaque(true);
            at += 4 * g.indices.len();
            descs.push(Retained::into_super(d));
        }
        let desc = MTLPrimitiveAccelerationStructureDescriptor::descriptor();
        desc.setGeometryDescriptors(Some(&NSArray::from_retained_slice(&descs)));
        desc.setUsage(MTLAccelerationStructureUsage::Refit);
        let sizes = self.dev.accelerationStructureSizesWithDescriptor(&desc);
        attach(cb)?;
        if let Some((s, _)) = reuse {
            let scratch = self
                .dev
                .newBufferWithLength_options(sizes.refitScratchBufferSize.max(16), MTLResourceOptions::StorageModePrivate)
                .ok_or("no scratch")?;
            // In `shared`, the group's encoder is ordered instead.
            let own = if shared.is_some() { None } else { Some(self.accel_encoder(cb, "refit")?) };
            let enc = shared.or(own.as_deref()).ok_or("no encoder")?;
            if let (Some(o), Some(_)) = (order, &own) {
                o.wait_accel(enc);
            }
            for g in &b.geometries {
                enc.useResource_usage(ProtocolObject::from_ref(&*g.vertices.buf), MTLResourceUsage::Read);
            }
            // SAFETY: `s` was built from this descriptor's triangles with refit usage; the refit is in
            // place and the scratch buffer has the size Metal asked for.
            unsafe {
                enc.refitAccelerationStructure_descriptor_destination_scratchBuffer_scratchBufferOffset(&s, &desc, None, Some(&scratch), 0);
            }
            if let (Some(o), Some(_)) = (order, &own) {
                o.update_accel(enc);
            }
            if own.is_some() {
                enc.endEncoding();
            }
            REFITTED.fetch_add(1, Relaxed);
            if let Ok(mut r) = REFIT.lock()
                && let Some(e) = r.get_or_insert_with(HashMap::new).get_mut(&b.structure)
            {
                e.1 += 1;
            }
            return Ok(());
        }
        let (s, _) = structure_for(&self.dev, &KEPT, b.structure, sizes.accelerationStructureSize)?;
        let scratch = self
            .dev
            .newBufferWithLength_options(sizes.buildScratchBufferSize.max(16), MTLResourceOptions::StorageModePrivate)
            .ok_or("no scratch")?;
        // In `shared`, the group's encoder is ordered instead.
        let own = if shared.is_some() { None } else { Some(self.accel_encoder(cb, "build")?) };
        let enc = shared.or(own.as_deref()).ok_or("no encoder")?;
        if let (Some(o), Some(_)) = (order, &own) {
            o.wait_accel(enc);
        }
        for g in &b.geometries {
            enc.useResource_usage(ProtocolObject::from_ref(&*g.vertices.buf), MTLResourceUsage::Read);
        }
        enc.buildAccelerationStructure_descriptor_scratchBuffer_scratchBufferOffset(&s, &desc, &scratch, 0);
        if let (Some(o), Some(_)) = (order, &own) {
            o.update_accel(enc);
        }
        if own.is_some() {
            enc.endEncoding();
        }
        BUILT.fetch_add(1, Relaxed);
        TRIANGLES.fetch_add(total as u64 / 3, Relaxed);
        let mut kept = KEPT.lock().map_err(|_| "poisoned")?;
        kept.get_or_insert_with(|| Kept(HashMap::new())).0.insert(b.structure, (s, index));
        if let Ok(mut r) = REFIT.lock() {
            r.get_or_insert_with(HashMap::new).insert(b.structure, (counts, 0));
        }
        Ok(())
    }

    /// The structure kept for `b` and its index buffer, when `b` has the triangles it was last fully
    /// built from (same geometries, same index counts and indices) and it has not been refitted
    /// [`REFITS_MAX`] times since.
    fn refittable(&self, b: &RtBuild<Rc<Buffer>>, counts: &[usize], total: usize) -> Option<(Structure, Retained<ProtocolObject<dyn MTLBuffer>>)> {
        let fits = REFIT.lock().ok()?.as_ref()?.get(&b.structure).is_some_and(|(c, n)| c == counts && *n < REFITS_MAX);
        if !fits {
            return None;
        }
        let (s, index) = KEPT.lock().ok()?.as_ref()?.0.get(&b.structure).cloned()?;
        if index.length() != 4 * total {
            return None;
        }
        // SAFETY: the buffer is shared memory of `total` indices, written once before its build and only read since.
        let old = unsafe { std::slice::from_raw_parts(index.contents().as_ptr().cast::<u32>(), total) };
        let mut at = 0;
        for g in &b.geometries {
            if old[at..at + g.indices.len()] != g.indices[..] {
                return None;
            }
            at += g.indices.len();
        }
        Some((s, index))
    }
}

impl Metal {
    /// An acceleration structure encoder on `cb`, its pass sampled when pass timing is on.
    fn accel_encoder(
        &self,
        cb: &ProtocolObject<dyn MTLCommandBuffer>,
        what: &str,
    ) -> Result<Retained<ProtocolObject<dyn MTLAccelerationStructureCommandEncoder>>, String> {
        let timed = self.samples.borrow_mut().as_mut().and_then(|s| s.accel(crate::pass_timing::key("accel", what, 1, &[])));
        match timed {
            Some(d) => Some(cb.accelerationStructureCommandEncoderWithDescriptor(&d)),
            None => cb.accelerationStructureCommandEncoder(),
        }
        .ok_or_else(|| "no encoder".to_string())
    }

    fn converter(&self) -> Result<Retained<ProtocolObject<dyn MTLComputePipelineState>>, String> {
        let mut c = CONVERTER.lock().map_err(|_| "poisoned")?;
        let c = c.get_or_insert_with(|| {
            let lib = self
                .dev
                .newLibraryWithSource_options_error(&objc2_foundation::NSString::from_str(CONVERT), None)
                .map_err(|e| e.localizedDescription().to_string())?;
            let f = lib.newFunctionWithName(&objc2_foundation::NSString::from_str("convert")).ok_or("no convert")?;
            self.dev.newComputePipelineStateWithFunction_error(&f).map(Convert).map_err(|e| e.localizedDescription().to_string())
        });
        c.as_ref().map(|c| c.0.clone()).map_err(Clone::clone)
    }

    /// Converts `count` instance records at `at` in `records` on the GPU and builds a top-level
    /// structure from them, kept under the console structure's address `structure`.
    fn try_tlas_build(
        &self,
        cb: &ProtocolObject<dyn MTLCommandBuffer>,
        structure: u64,
        records: &Buffer,
        at: *const u8,
        count: u32,
        order: Option<&Order<'_>>,
    ) -> Result<(), String> {
        let pso = self.converter()?;
        // The bottom-level structures known now (earlier builds in this command buffer included).
        let (mut table, mut used): (Vec<u64>, Vec<Structure>) = (Vec::new(), Vec::new());
        {
            let kept = KEPT.lock().map_err(|_| "poisoned")?;
            let mut all: Vec<_> = kept.as_ref().map(|k| k.0.iter().map(|(a, (s, _))| (*a, s.clone())).collect()).unwrap_or_default();
            all.sort_by_key(|(a, _)| *a);
            for (a, s) in all {
                table.extend([a, super::resource_id(s.gpuResourceID())]);
                used.push(s);
            }
        }
        if used.is_empty() {
            return Err("no bottom-level structures yet".into());
        }
        let n = (table.len() / 2) as u32;
        let shared = MTLResourceOptions::StorageModeShared;
        // SAFETY: `table` outlives the call, which copies it.
        let table_buf = unsafe {
            self.dev.newBufferWithBytes_length_options(std::ptr::NonNull::new(table.as_ptr().cast_mut().cast()).ok_or("no table")?, 8 * table.len(), shared)
        }
        .ok_or("no table buffer")?;
        let descs = self.dev.newBufferWithLength_options(72 * count as usize, MTLResourceOptions::StorageModePrivate).ok_or("no descriptors")?;
        let offset = (at as usize).checked_sub(records.base as usize).ok_or("records before their buffer")?;
        let local = self.dev.newFence().ok_or("no fence")?;

        let enc = cb.computeCommandEncoder().ok_or("no compute encoder")?;
        if let Some(o) = order {
            o.wait_compute(&enc);
        }
        enc.setComputePipelineState(&pso);
        // SAFETY: the buffers hold what the kernel reads and writes at these indices.
        unsafe {
            enc.setBuffer_offset_atIndex(Some(&records.buf), offset, 0);
            enc.setBuffer_offset_atIndex(Some(&descs), 0, 1);
            enc.setBuffer_offset_atIndex(Some(&table_buf), 0, 2);
            enc.setBytes_length_atIndex(std::ptr::NonNull::from(&n).cast(), 4, 3);
            enc.setBytes_length_atIndex(std::ptr::NonNull::from(&count).cast(), 4, 4);
        }
        enc.dispatchThreads_threadsPerThreadgroup(
            MTLSize { width: count as usize, height: 1, depth: 1 },
            MTLSize { width: 64, height: 1, depth: 1 },
        );
        enc.updateFence(&local);
        enc.endEncoding();

        let desc = MTLInstanceAccelerationStructureDescriptor::descriptor();
        desc.setInstanceDescriptorType(MTLAccelerationStructureInstanceDescriptorType::Indirect);
        desc.setInstanceDescriptorBuffer(Some(&descs));
        // SAFETY: each descriptor the kernel writes is 72 bytes.
        unsafe { desc.setInstanceDescriptorStride(72) };
        desc.setInstanceCount(count as usize);
        let sizes = self.dev.accelerationStructureSizesWithDescriptor(&desc);
        attach(cb)?;
        let (s, new) = structure_for(&self.dev, &TOP, structure, sizes.accelerationStructureSize)?;
        let _ = new;
        publish(structure, &s, ((at as u64).wrapping_sub(structure) / 8) as u32)?;
        let scratch = self
            .dev
            .newBufferWithLength_options(sizes.buildScratchBufferSize.max(16), MTLResourceOptions::StorageModePrivate)
            .ok_or("no scratch")?;
        let enc = self.accel_encoder(cb, "tlas")?;
        enc.waitForFence(&local);
        if let Some(o) = order {
            o.wait_accel(&enc);
        }
        enc.buildAccelerationStructure_descriptor_scratchBuffer_scratchBufferOffset(&s, &desc, &scratch, 0);
        if let Some(o) = order {
            o.update_accel(&enc);
        }
        enc.endEncoding();
        TOP_BUILT.fetch_add(1, Relaxed);
        let mut top = TOP.lock().map_err(|_| "poisoned")?;
        top.get_or_insert_with(|| Kept(HashMap::new())).0.insert(structure, (s, descs));
        drop(used);
        Ok(())
    }
}
