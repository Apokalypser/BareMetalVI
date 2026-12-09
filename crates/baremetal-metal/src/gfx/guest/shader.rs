pub(super) const SOURCE: &str = r#"
#include <metal_stdlib>
using namespace metal;

struct Entry { ulong gpu, texture, size; };
struct JobEntry { uint index; uint slot[8]; };
struct CompactEntry { uint index; uint v[4]; };
struct Params {
    ulong table_words;
    uint first_pair, pair_end, flags, count;
};
enum { Match, GpuDiffers, SizeDiffers, Fallback, CpuPending };
struct Difference { uint id, kind; Entry gpu, cpu; };
struct Feedback { atomic_uint counts[5], logged; Difference diffs[64]; };

uint fnv32(device const uchar *bytes) {
    uint hash = 0x811c9dc5u;
    for (uint i = 0; i < 16; ++i) hash = (hash ^ bytes[i]) * 0x01000193u;
    return hash;
}

uint2 page_entry(device const uint *table, constant Params &p, ulong addr) {
    uint lo = uint(addr), hi = uint(addr >> 32);
    uint block = table[(hi << 4) | (lo >> 28)];
    ulong at = 4096ul + 2ul * ((ulong(block) << 12) | ((lo >> 16) & 0xfffu));
    if (at + 1 >= p.table_words) return uint2(p.first_pair, 0);
    return uint2(table[at], table[at + 1]);
}

Entry translate_v(uint4 v, device const uint *table,
                  constant Params &p, device const Entry *heap,
                  thread uint &stride) {
    uint element = (v.y >> 16) & 0x3fffu;
    bool cbv = v.w == CONSTANT_DWORD3, raw = ((v.w >> 28) & 3u) == 3u;
    stride = cbv || raw ? 4u : element;
    ulong addr = (ulong(v.y & 0xffffu) << 32) | v.x;
    ulong size = ulong(v.z) * (raw ? 1u : cbv ? 16u : element);
    if (!addr || !size || size > 0xfffffffful || addr + size > (1ul << 40)) return {};
    ulong first = addr >> 16, last = (addr + size - 1) >> 16;
    if (last - first >= 2048) return {};
    uint2 pair = page_entry(table, p, addr);
    if (pair.x <= p.first_pair || pair.x >= p.pair_end || ((pair.x - p.first_pair) & 1u)) return {};
    for (ulong page = first + 1; page <= last; ++page) {
        if (any(page_entry(table, p, page << 16) != pair)) return {};
    }
    Entry base = heap[pair.x];
    uint offset = uint(addr) - pair.y;
    if (!base.gpu || ulong(offset) + size > base.size) return {};
    return {base.gpu + offset, 0, size};
}

// A null-view marker (`BAREMETAL_GUEST_NULLS`): the heap's null view (pair 0) or a zeroed entry.
bool null_entry(uint4 v, device const Entry *heap, constant Params &p, thread Entry &entry) {
    if (v.x != 0 || v.y != 0 || v.z != 0) return false;
    if (v.w == NULL_BUFFER_DWORD3) { entry = heap[p.first_pair]; entry.size = 0; return true; }
    if (v.w == NULL_IMAGE_DWORD3) { entry = Entry{}; return true; }
    return false;
}

void write_null(uint index, Entry entry, device Entry *heap, device uint4 *addresses,
                device uint *strides, constant Params &p) {
    heap[index] = entry;
    if (p.flags & 2u) {
        addresses[2 * index] = uint4(0);
        addresses[2 * index + 1] = uint4(0);
    }
    if ((p.flags & 4u) && index < HEAP_VIEWS) {
        strides[index] = 0;
        if (p.flags & 8u) strides[HEAP_VIEWS + index] = 0;
    }
}

kernel void translate_guest(device const JobEntry *job [[buffer(0)]],
                            device const uint *table [[buffer(1)]],
                            device Entry *heap [[buffer(2)]],
                            device Entry *shadow [[buffer(3)]],
                            device uint4 *addresses [[buffer(4)]],
                            device uint *strides [[buffer(5)]],
                            device Feedback *feedback [[buffer(6)]],
                            constant Params &p [[buffer(7)]],
                            uint id [[thread_position_in_grid]]) {
    uint index = job[id].index, stride = 0;
    device const uint *slot = job[id].slot;
    if (slot[0] != VIEW_TAG || slot[3] != (fnv32((device const uchar *)(slot + 4)) | 1u)) {
        if (p.flags & 1u) shadow[id] = {};
        return;
    }
    uint4 v = uint4(slot[4], slot[5], slot[6], slot[7]);
    Entry null;
    if (null_entry(v, heap, p, null)) {
        if (p.flags & 1u) shadow[id] = null;
        else write_null(index, null, heap, addresses, strides, p);
        return;
    }
    Entry entry = translate_v(v, table, p, heap, stride);
    if (!entry.gpu) {
        uint at = atomic_fetch_add_explicit(&feedback->counts[Fallback], 1u, memory_order_relaxed);
        ((device uint *)(feedback + 1))[at] = id;
    }
    if (p.flags & 1u) {
        shadow[id] = entry;
    } else {
        heap[index] = entry;
        if (p.flags & 2u) {
            addresses[2 * index] = entry.gpu ? v : uint4(0);
            addresses[2 * index + 1] = uint4(0);
        }
        if ((p.flags & 4u) && index < HEAP_VIEWS) {
            strides[index] = entry.gpu ? stride : 0;
            if (p.flags & 8u) strides[HEAP_VIEWS + index] = 0;
        }
    }
}
kernel void translate_guest_compact(device const CompactEntry *job [[buffer(0)]],
                                    device const uint *table [[buffer(1)]],
                                    device Entry *heap [[buffer(2)]],
                                    device Entry *shadow [[buffer(3)]],
                                    device uint4 *addresses [[buffer(4)]],
                                    device uint *strides [[buffer(5)]],
                                    device Feedback *feedback [[buffer(6)]],
                                    constant Params &p [[buffer(7)]],
                                    uint id [[thread_position_in_grid]]) {
    uint index = job[id].index, stride = 0;
    uint4 v = uint4(job[id].v[0], job[id].v[1], job[id].v[2], job[id].v[3]);
    Entry null;
    if (null_entry(v, heap, p, null)) {
        write_null(index, null, heap, addresses, strides, p);
        return;
    }
    Entry entry = translate_v(v, table, p, heap, stride);
    if (!entry.gpu) {
        uint at = atomic_fetch_add_explicit(&feedback->counts[Fallback], 1u, memory_order_relaxed);
        ((device uint *)(feedback + 1))[at] = id;
    }
    heap[index] = entry;
    if (p.flags & 2u) {
        addresses[2 * index] = entry.gpu ? v : uint4(0);
        addresses[2 * index + 1] = uint4(0);
    }
    if ((p.flags & 4u) && index < HEAP_VIEWS) {
        strides[index] = entry.gpu ? stride : 0;
        if (p.flags & 8u) strides[HEAP_VIEWS + index] = 0;
    }
}
kernel void compare_guest(device const JobEntry *job [[buffer(0)]],
                          device const Entry *heap [[buffer(2)]],
                          device const Entry *shadow [[buffer(3)]],
                          device Feedback *feedback [[buffer(6)]],
                          constant Params &p [[buffer(7)]],
                          uint id [[thread_position_in_grid]]) {
    Entry gpu = shadow[id];
    if (!gpu.gpu) return;
    uint index = job[id].index;
    Entry cpu = heap[index];
    // A zero-sized CPU buffer entry has no completed buffer mirror to compare.
    uint kind = !cpu.size && !cpu.texture ? CpuPending :
                gpu.gpu != cpu.gpu || cpu.texture ? GpuDiffers :
                gpu.size != cpu.size ? SizeDiffers : Match;
    uint n = atomic_fetch_add_explicit(&feedback->counts[kind], 1u, memory_order_relaxed);
    if (kind == CpuPending) ((device uint *)(feedback + 1))[p.count - 1 - n] = id;
    if (kind != Match) {
        uint at = atomic_fetch_add_explicit(&feedback->logged, 1u, memory_order_relaxed);
        if (at < 64) feedback->diffs[at] = {id, kind, gpu, cpu};
    }
}

struct ViewEntry { uint generation, pad; Entry entry; };

// `BAREMETAL_GPU_VIEWS`: job = (entry index, view index, generation, 0); a view whose table entry
// changed generation since is left alone (its slots are mirrored again on the CPU).
kernel void apply_views(device const uint4 *job [[buffer(0)]],
                        device const ViewEntry *views [[buffer(1)]],
                        device Entry *heap [[buffer(2)]],
                        constant Params &p [[buffer(7)]],
                        uint id [[thread_position_in_grid]]) {
    if (id >= p.count) return;
    uint4 j = job[id];
    ViewEntry v = views[j.y];
    if (v.generation == j.z) heap[j.x] = v.entry;
}
"#;
