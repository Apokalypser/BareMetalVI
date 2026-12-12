//! Native ray tracing through the converter: the emitter's ray-query probe (`emit::ray_query_probe`)
//! traces rays through a Metal instance structure (one instance of one triangle) whose converter
//! header sits in descriptor-heap slot 0. Skipped without the converter or a Metal device.

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::{NSArray, NSString};
use objc2_metal::*;

type Buf = Retained<ProtocolObject<dyn MTLBuffer>>;

fn buffer(dev: &ProtocolObject<dyn MTLDevice>, bytes: &[u8]) -> Buf {
    let len = bytes.len().max(16);
    let b = dev.newBufferWithLength_options(len, MTLResourceOptions::StorageModeShared).expect("a buffer");
    // SAFETY: a shared buffer of at least `bytes.len()` bytes.
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), b.contents().as_ptr().cast::<u8>(), bytes.len()) };
    b
}

fn words(v: &[u32]) -> Vec<u8> {
    v.iter().flat_map(|w| w.to_le_bytes()).collect()
}

fn floats(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|w| w.to_le_bytes()).collect()
}

fn build(
    dev: &ProtocolObject<dyn MTLDevice>,
    queue: &ProtocolObject<dyn MTLCommandQueue>,
    desc: &MTLAccelerationStructureDescriptor,
) -> Retained<ProtocolObject<dyn MTLAccelerationStructure>> {
    let sizes = dev.accelerationStructureSizesWithDescriptor(desc);
    let s = dev.newAccelerationStructureWithSize(sizes.accelerationStructureSize).expect("a structure");
    let scratch = dev
        .newBufferWithLength_options(sizes.buildScratchBufferSize.max(16), MTLResourceOptions::StorageModePrivate)
        .expect("scratch");
    let cb = queue.commandBuffer().expect("a command buffer");
    let enc = cb.accelerationStructureCommandEncoder().expect("an encoder");
    enc.buildAccelerationStructure_descriptor_scratchBuffer_scratchBufferOffset(&s, desc, &scratch, 0);
    enc.endEncoding();
    cb.commit();
    cb.waitUntilCompleted();
    s
}

/// Rays (origin, t_min, direction, t_max) and what each must commit: (status, t, primitive).
const RAYS: [([f32; 8], (u32, f32, u32)); 3] = [
    ([0.2, 0.2, 0.0, 0.0, 0.0, 0.0, 1.0, 100.0], (1, 5.0, 0)),
    ([2.0, 2.0, 0.0, 0.0, 0.0, 0.0, 1.0, 100.0], (0, 0.0, 0)),
    ([0.2, 0.2, 0.0, 0.0, 0.0, 0.0, 1.0, 4.0], (0, 0.0, 0)),
];

#[test]
fn ray_queries_find_a_triangle_of_a_metal_structure_on_the_gpu() {
    let Some(msc) = crate::msc::converter_for_test() else { return };
    let Some(dev) = MTLCreateSystemDefaultDevice() else {
        crate::msc::skip_or_fail("no Metal device");
        return;
    };
    let queue = dev.newCommandQueue().expect("a queue");
    let (_, lib) = msc.convert(&baremetal_shader::emit::ray_query_probe(0), None).expect("converted");
    let library = crate::metal::load_library(&dev, &lib).expect("a library");
    let f = library.newFunctionWithName(&NSString::from_str("main")).expect("main");
    let pipe = dev.newComputePipelineStateWithFunction_error(&f).expect("a pipeline");

    // One triangle at z = 5, one instance of it (identity, opaque, mask 0xff).
    let verts = buffer(&dev, &floats(&[0.0, 0.0, 5.0, 1.0, 0.0, 5.0, 0.0, 1.0, 5.0]));
    let tri = MTLAccelerationStructureTriangleGeometryDescriptor::descriptor();
    tri.setVertexBuffer(Some(&verts));
    tri.setVertexStride(12);
    tri.setTriangleCount(1);
    tri.setOpaque(true);
    let prim = MTLPrimitiveAccelerationStructureDescriptor::descriptor();
    let geos = NSArray::from_retained_slice(&[Retained::into_super(tri)]);
    prim.setGeometryDescriptors(Some(&geos));
    let blas = build(&dev, &queue, &prim);
    let mut inst = floats(&[1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0]);
    inst.extend(words(&[MTLAccelerationStructureInstanceOptions::Opaque.0, 0xff, 0, 0]));
    let instances = buffer(&dev, &inst);
    let top = MTLInstanceAccelerationStructureDescriptor::descriptor();
    // SAFETY: the instance buffer holds one default-layout descriptor indexing structure 0.
    unsafe {
        top.setInstancedAccelerationStructures(Some(&NSArray::from_slice(&[&*blas])));
        top.setInstanceDescriptorBuffer(Some(&instances));
        top.setInstanceCount(1);
    }
    let tlas = build(&dev, &queue, &top);

    // The converter's header (structure ID, instance contributions) and the heap.
    let contributions = buffer(&dev, &[0; 16]);
    let mut header = crate::gfx::resource_id(tlas.gpuResourceID()).to_le_bytes().to_vec();
    header.extend(contributions.gpuAddress().to_le_bytes());
    header.resize(64, 0);
    let header = buffer(&dev, &header);
    let rays = buffer(&dev, &floats(&RAYS.iter().flat_map(|r| r.0).collect::<Vec<_>>()));
    let out = buffer(&dev, &[0xAB; 16 * 32]);
    let heap = buffer(
        &dev,
        &[
            header.gpuAddress(), 0, 0,
            rays.gpuAddress(), 0, rays.length() as u64,
            out.gpuAddress(), 0, out.length() as u64,
        ]
        .iter()
        .flat_map(|w| w.to_le_bytes())
        .collect::<Vec<_>>(),
    );

    let cb = queue.commandBuffer().expect("a command buffer");
    let enc = cb.computeCommandEncoder().expect("an encoder");
    enc.setComputePipelineState(&pipe);
    // SAFETY: slot 0 is the converter's descriptor heap; every resource it reaches is made resident.
    unsafe { enc.setBuffer_offset_atIndex(Some(&heap), 0, 0) };
    for r in [&header, &contributions, &rays, &out, &verts, &instances] {
        enc.useResource_usage(ProtocolObject::from_ref(&**r), MTLResourceUsage::Read | MTLResourceUsage::Write);
    }
    for s in [&tlas, &blas] {
        enc.useResource_usage(ProtocolObject::from_ref(&**s), MTLResourceUsage::Read);
    }
    enc.dispatchThreadgroups_threadsPerThreadgroup(
        MTLSize { width: 1, height: 1, depth: 1 },
        MTLSize { width: 32, height: 1, depth: 1 },
    );
    enc.endEncoding();
    cb.commit();
    cb.waitUntilCompleted();
    assert!(cb.error().is_none(), "{:?}", cb.error());

    // SAFETY: the shared output buffer, complete after the wait.
    let got = unsafe { std::slice::from_raw_parts(out.contents().as_ptr().cast::<u32>(), 4 * RAYS.len()) };
    for (n, (_, (status, t, primitive))) in RAYS.iter().enumerate() {
        let g = &got[4 * n..4 * n + 4];
        assert_eq!(g[0], *status, "ray {n}: status, got {g:x?}");
        if *status == 1 {
            assert!((f32::from_bits(g[1]) - t).abs() < 1e-4, "ray {n}: t, got {}", f32::from_bits(g[1]));
            assert_eq!(g[2], *primitive, "ray {n}: primitive");
        }
    }
}
