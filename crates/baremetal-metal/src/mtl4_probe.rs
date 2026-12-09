//! M4-0 (konzept Metal 4): can the existing objects run on a Metal 4 queue? A compute pipeline
//! made the Metal 3 way, a buffer bound by GPU address through an argument table, a fill in the
//! compute encoder, residency through a set, and ordering with a Metal 3 queue by a shared event
//! in both directions.

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::{NSRange, NSString};
use objc2_metal::*;
use std::ptr::NonNull;

#[test]
fn a_metal4_queue_runs_a_metal3_pipeline_and_orders_with_a_metal3_queue() {
    let dev = MTLCreateSystemDefaultDevice().expect("no Metal device");
    let Some(q4) = dev.newMTL4CommandQueue() else {
        panic!("no Metal 4 queue on this device");
    };
    let q3 = dev.newCommandQueue().expect("queue");
    let src = "kernel void k(device uint *o [[buffer(0)]], uint i [[thread_position_in_grid]]) { o[i] += 1 + i; }";
    let lib = dev.newLibraryWithSource_options_error(&NSString::from_str(src), None).expect("library");
    let f = lib.newFunctionWithName(&NSString::from_str("k")).expect("function");
    let pso = dev.newComputePipelineStateWithFunction_error(&f).expect("pipeline");
    let n = 256usize;
    let out = dev.newBufferWithLength_options(n * 4, MTLResourceOptions::StorageModeShared).expect("buffer");
    let late = dev.newBufferWithLength_options(16, MTLResourceOptions::StorageModeShared).expect("buffer");
    let set = dev.newResidencySetWithDescriptor_error(&MTLResidencySetDescriptor::new()).expect("set");
    set.addAllocation(ProtocolObject::from_ref(&*out));
    set.commit();
    q4.addResidencySet(&set);
    let ad = MTL4ArgumentTableDescriptor::new();
    ad.setMaxBufferBindCount(1);
    let table = dev.newArgumentTableWithDescriptor_error(&ad).expect("argument table");
    // SAFETY: the address is the live buffer's, binding 0 is inside the table.
    unsafe { table.setAddress_atIndex(out.gpuAddress(), 0) };
    let ev = dev.newSharedEvent().expect("event");

    // Metal 4: wait for the Metal 3 queue (1), fill, barrier, dispatch, then signal 2.
    let alloc = dev.newCommandAllocator().expect("allocator");
    let cb = dev.newCommandBuffer().expect("Metal 4 command buffer");
    cb.beginCommandBufferWithAllocator(&alloc);
    let e = cb.computeCommandEncoder().expect("compute encoder");
    // SAFETY: the range is inside `out`.
    unsafe { e.fillBuffer_range_value(&out, NSRange::new(0, n * 4), 5) };
    e.barrierAfterEncoderStages_beforeEncoderStages_visibilityOptions(MTLStages::Blit, MTLStages::Dispatch, MTL4VisibilityOptions::Device);
    e.setComputePipelineState(&pso);
    e.setArgumentTable(Some(&table));
    e.dispatchThreads_threadsPerThreadgroup(MTLSize { width: n, height: 1, depth: 1 }, MTLSize { width: 64, height: 1, depth: 1 });
    e.endEncoding();
    cb.endCommandBuffer();
    q4.waitForEvent_value(ProtocolObject::from_ref(&*ev), 1);
    let mut one = NonNull::from(&*cb);
    // SAFETY: one live, ended command buffer.
    unsafe { q4.commit_count(NonNull::from(&mut one), 1) };
    q4.signalEvent_value(ProtocolObject::from_ref(&*ev), 2);

    // Metal 3: the reverse direction, a fill that may start only after the Metal 4 work (2).
    let after = q3.commandBuffer().expect("cb");
    after.encodeWaitForEvent_value(ProtocolObject::from_ref(&*ev), 2);
    let b = after.blitCommandEncoder().expect("blit");
    b.fillBuffer_range_value(&late, NSRange::new(0, 16), 9);
    b.endEncoding();
    after.commit();
    // The Metal 4 queue still waits for 1: nothing may have run yet.
    std::thread::sleep(std::time::Duration::from_millis(50));
    // SAFETY: shared storage, the GPU has not been allowed to write.
    let first = unsafe { out.contents().cast::<u32>().as_ptr().read_volatile() };
    assert_eq!(first, 0, "the Metal 4 queue ran before its wait");
    let start = q3.commandBuffer().expect("cb");
    start.encodeSignalEvent_value(ProtocolObject::from_ref(&*ev), 1);
    start.commit();
    after.waitUntilCompleted();
    assert_eq!(after.status(), MTLCommandBufferStatus::Completed, "{:?}", after.error());
    // SAFETY: both writers have completed.
    let got: Vec<u32> = (0..n).map(|i| unsafe { out.contents().cast::<u32>().as_ptr().add(i).read_volatile() }).collect();
    let want: Vec<u32> = (0..n as u32).map(|i| 0x0505_0505 + 1 + i).collect();
    assert_eq!(got, want);
    // SAFETY: shared storage, completed.
    assert_eq!(unsafe { late.contents().cast::<u32>().as_ptr().read_volatile() }, 0x0909_0909);
    let _keep: (Retained<_>, Retained<_>) = (alloc, set);
}

/// Draw-merging (konzept Metal 4 §9): what 2 500 small indirect mesh draws, each with its own root
/// bytes for mesh and fragment, cost against one merged draw whose mesh shader finds its draw by a
/// 7-step search. CPU: encoding and commit; GPU: command buffer time. Run with `--ignored --nocapture`.
#[test]
#[ignore]
fn bench_merged_against_single_indirect_mesh_draws() {
    let dev = MTLCreateSystemDefaultDevice().expect("no Metal device");
    let q = dev.newCommandQueue().expect("queue");
    let src = r#"
        #include <metal_stdlib>
        using namespace metal;
        struct V { float4 p [[position]]; };
        struct P { uint draw [[flat]]; };
        using M = mesh<V, P, 3, 1, topology::triangle>;
        struct Root { uint draw; uint pad[15]; };
        [[mesh]] void single_ms(M m, constant Root &r [[buffer(2)]], uint g [[threadgroup_position_in_grid]], uint t [[thread_index_in_threadgroup]]) {
            float x = float((r.draw * 7 + g) % 64) / 32.0 - 1.0;
            if (t < 3) m.set_vertex(t, V{float4(x + 0.01 * float(t), 0.01 * float(t == 2), 0.5, 1)});
            if (t == 0) { m.set_primitive_count(1); m.set_index(0, 0); m.set_index(1, 1); m.set_index(2, 2); m.set_primitive(0, P{r.draw}); }
        }
        [[mesh]] void merged_ms(M m, constant uint *offsets [[buffer(3)]], constant Root *roots [[buffer(4)]], uint g [[threadgroup_position_in_grid]], uint t [[thread_index_in_threadgroup]]) {
            uint lo = 0;
            for (uint step = 64; step > 0; step >>= 1) { if (offsets[lo + step] <= g) lo += step; }
            uint d = roots[lo].draw; uint lg = g - offsets[lo];
            float x = float((d * 7 + lg) % 64) / 32.0 - 1.0;
            if (t < 3) m.set_vertex(t, V{float4(x + 0.01 * float(t), 0.01 * float(t == 2), 0.5, 1)});
            if (t == 0) { m.set_primitive_count(1); m.set_index(0, 0); m.set_index(1, 1); m.set_index(2, 2); m.set_primitive(0, P{d}); }
        }
        fragment float4 fs(P p [[stage_in]], constant Root &r [[buffer(2)]]) { return float4(float(p.draw & 255) / 255.0, float(r.pad[0]), 0, 1); }
    "#;
    let lib = dev.newLibraryWithSource_options_error(&NSString::from_str(src), None).expect("library");
    let func = |n: &str| lib.newFunctionWithName(&NSString::from_str(n)).expect("function");
    let pipe = |ms: &str| {
        let d = MTLMeshRenderPipelineDescriptor::new();
        // SAFETY: functions of this device's library, of the right stages.
        unsafe { d.setMeshFunction(Some(&func(ms))); d.setFragmentFunction(Some(&func("fs"))); }
        // SAFETY: attachment 0 exists on every descriptor.
        unsafe { d.colorAttachments().objectAtIndexedSubscript(0) }.setPixelFormat(MTLPixelFormat::RGBA8Unorm);
        dev.newRenderPipelineStateWithMeshDescriptor_options_reflection_error(&d, MTLPipelineOption::None, None).expect("mesh pipeline")
    };
    let (single, merged) = (pipe("single_ms"), pipe("merged_ms"));
    // SAFETY: valid size and format.
    let td = unsafe { MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(MTLPixelFormat::RGBA8Unorm, 512, 512, false) };
    td.setUsage(MTLTextureUsage::RenderTarget);
    td.setStorageMode(MTLStorageMode::Private);
    let target = dev.newTextureWithDescriptor(&td).expect("target");
    let n = 2500usize;
    let groups_of = |i: usize| (i % 3) as u32 + 1;
    let shared = MTLResourceOptions::StorageModeShared;
    let records = dev.newBufferWithLength_options(n * 12, shared).expect("records");
    let offsets = dev.newBufferWithLength_options(4 * 4096, shared).expect("offsets");
    let roots = dev.newBufferWithLength_options(64 * 4096, shared).expect("roots");
    let merged_record = dev.newBufferWithLength_options(12, shared).expect("record");
    // SAFETY: all writes are inside the shared buffers, before any GPU use.
    let total = unsafe {
        let (r, o, rt) = (records.contents().cast::<u32>().as_ptr(), offsets.contents().cast::<u32>().as_ptr(), roots.contents().cast::<u32>().as_ptr());
        let mut sum = 0u32;
        for i in 0..4096 {
            o.add(i).write(if i < n { sum } else { u32::MAX });
            if i < n {
                let g = groups_of(i);
                r.add(3 * i).write(g); r.add(3 * i + 1).write(1); r.add(3 * i + 2).write(1);
                rt.add(16 * i).write(i as u32);
                sum += g;
            }
        }
        let m = merged_record.contents().cast::<u32>().as_ptr();
        m.write(sum); m.add(1).write(1); m.add(2).write(1);
        sum
    };
    let tg = MTLSize { width: 32, height: 1, depth: 1 };
    let run = |merge: bool| -> (f64, f64) {
        let pass = MTLRenderPassDescriptor::new();
        // SAFETY: attachment 0 exists.
        let a = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
        a.setTexture(Some(&target));
        a.setLoadAction(MTLLoadAction::Clear);
        a.setStoreAction(MTLStoreAction::Store);
        let t0 = std::time::Instant::now();
        let cb = q.commandBuffer().expect("cb");
        let e = cb.renderCommandEncoderWithDescriptor(&pass).expect("encoder");
        if merge {
            e.setRenderPipelineState(&merged);
            // SAFETY: live buffers at in-range slots; the record is complete.
            unsafe {
                e.setMeshBuffer_offset_atIndex(Some(&offsets), 0, 3);
                e.setMeshBuffer_offset_atIndex(Some(&roots), 0, 4);
                e.drawMeshThreadgroupsWithIndirectBuffer_indirectBufferOffset_threadsPerObjectThreadgroup_threadsPerMeshThreadgroup(&merged_record, 0, tg, tg);
            }
        } else {
            e.setRenderPipelineState(&single);
            let mut root = [0u32; 16];
            for i in 0..n {
                root[0] = i as u32;
                let p = NonNull::new(root.as_mut_ptr().cast()).unwrap();
                // SAFETY: setBytes copies 64 bytes; the record at 12*i is complete.
                unsafe {
                    e.setMeshBytes_length_atIndex(p, 64, 2);
                    e.setFragmentBytes_length_atIndex(p, 64, 2);
                    e.drawMeshThreadgroupsWithIndirectBuffer_indirectBufferOffset_threadsPerObjectThreadgroup_threadsPerMeshThreadgroup(&records, 12 * i, tg, tg);
                }
            }
        }
        e.endEncoding();
        cb.commit();
        let cpu = t0.elapsed().as_secs_f64() * 1e3;
        cb.waitUntilCompleted();
        assert_eq!(cb.status(), MTLCommandBufferStatus::Completed, "{:?}", cb.error());
        (cpu, (cb.GPUEndTime() - cb.GPUStartTime()) * 1e3)
    };
    let median = |merge: bool| {
        let mut v: Vec<(f64, f64)> = (0..25).map(|_| run(merge)).collect();
        v.sort_by(|a, b| a.0.total_cmp(&b.0));
        let cpu = v[12].0;
        v.sort_by(|a, b| a.1.total_cmp(&b.1));
        (cpu, v[12].1)
    };
    let (s, m) = (median(false), median(true));
    println!("draw merge bench: {n} draws, {total} groups; single cpu {:.3} ms gpu {:.3} ms; merged cpu {:.3} ms gpu {:.3} ms", s.0, s.1, m.0, m.1);
}
