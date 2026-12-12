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
static BUILT: AtomicU64 = AtomicU64::new(0);
static TRIANGLES: AtomicU64 = AtomicU64::new(0);

/// The bottom-level structure built for the console structure at `at`, if any.
pub fn structure_at(at: u64) -> Option<Structure> {
    KEPT.lock().ok()?.as_ref()?.0.get(&at).map(|k| k.0.clone())
}

/// Structures kept, builds made, triangles built.
pub fn counts() -> (usize, u64, u64) {
    let kept = KEPT.lock().ok().and_then(|k| k.as_ref().map(|k| k.0.len())).unwrap_or(0);
    (kept, BUILT.load(Relaxed), TRIANGLES.load(Relaxed))
}

impl Metal {
    /// Encodes the build of `b` into `cb` (no encoder open on it), ordered after the passes before.
    pub(super) fn encode_rt_build(
        &self,
        cb: &ProtocolObject<dyn MTLCommandBuffer>,
        b: &RtBuild<Rc<Buffer>>,
        order: Option<&Order<'_>>,
    ) {
        if let Err(e) = self.try_rt_build(cb, b, order) {
            static SAID: AtomicU64 = AtomicU64::new(0);
            if SAID.fetch_add(1, Relaxed) < 8 {
                tracing::warn!(structure = format_args!("{:#x}", b.structure), error = %e, "rt: a bottom-level build was left out");
            }
        }
    }

    fn try_rt_build(
        &self,
        cb: &ProtocolObject<dyn MTLCommandBuffer>,
        b: &RtBuild<Rc<Buffer>>,
        order: Option<&Order<'_>>,
    ) -> Result<(), String> {
        let total: usize = b.geometries.iter().map(|g| g.indices.len()).sum();
        if total == 0 {
            return Err("no triangles".into());
        }
        // One index buffer for the build: each geometry's triangles at its own offset.
        let bytes: Vec<u8> = b.geometries.iter().flat_map(|g| g.indices.iter().flat_map(|i| i.to_le_bytes())).collect();
        // SAFETY: `bytes` outlives the call, which copies it.
        let index = unsafe {
            self.dev.newBufferWithBytes_length_options(
                std::ptr::NonNull::new(bytes.as_ptr().cast_mut().cast()).ok_or("no bytes")?,
                bytes.len(),
                MTLResourceOptions::StorageModeShared,
            )
        }
        .ok_or("no index buffer")?;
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
        let sizes = self.dev.accelerationStructureSizesWithDescriptor(&desc);
        let s = self.dev.newAccelerationStructureWithSize(sizes.accelerationStructureSize).ok_or("no structure")?;
        let scratch = self
            .dev
            .newBufferWithLength_options(sizes.buildScratchBufferSize.max(16), MTLResourceOptions::StorageModePrivate)
            .ok_or("no scratch")?;
        let enc = cb.accelerationStructureCommandEncoder().ok_or("no encoder")?;
        if let Some(o) = order {
            o.wait_accel(&enc);
        }
        for g in &b.geometries {
            enc.useResource_usage(ProtocolObject::from_ref(&*g.vertices.buf), MTLResourceUsage::Read);
        }
        enc.buildAccelerationStructure_descriptor_scratchBuffer_scratchBufferOffset(&s, &desc, &scratch, 0);
        if let Some(o) = order {
            o.update_accel(&enc);
        }
        enc.endEncoding();
        BUILT.fetch_add(1, Relaxed);
        TRIANGLES.fetch_add(total as u64 / 3, Relaxed);
        let mut kept = KEPT.lock().map_err(|_| "poisoned")?;
        kept.get_or_insert_with(|| Kept(HashMap::new())).0.insert(b.structure, (s, index));
        Ok(())
    }
}
