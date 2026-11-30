//! The GPU host's switches: each switch this crate reads with `Switch::on` answers as
//! the expression the crate used before the registry (#513), for the values testers type.

use std::ffi::OsStr;

use baremetal_core::switches::Switch;

/// `env_on` / `env_flag` before the registry: a non-zero number is on, empty or zero is off,
/// unset or other text gives the default.
fn number(v: Option<&OsStr>, default: bool) -> bool {
    let Some(text) = v.and_then(OsStr::to_str).map(str::trim) else {
        return default;
    };
    if text.is_empty() {
        return false;
    }
    let digits = text.strip_prefix(['-', '+']).unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return default;
    }
    digits.bytes().any(|b| b != b'0')
}

#[test]
fn reads_keep_their_rule() {
    #[allow(clippy::type_complexity)]
    let old: &[(Switch, fn(Option<&OsStr>) -> bool)] = &[
        (baremetal_core::switches::BUFFER_FAST, |v| {
            v.is_none_or(|v| v != "0")
        }),
        (baremetal_core::switches::BVH_BUILDER, |v| number(v, false)),
        (baremetal_core::switches::COLD_HEAP_EVICT, |v| {
            v.is_some_and(|v| v == "1")
        }),
        (baremetal_core::switches::CONSOLE_COMPUTE, |v| {
            number(v, false)
        }),
        (baremetal_core::switches::CONSOLE_PIPELINES, |v| {
            v.is_none_or(|v| v != "0")
        }),
        (baremetal_core::switches::COPIES_IN_VIDEO_MEMORY, |v| {
            v.is_some_and(|v| v != "0")
        }),
        (baremetal_core::switches::COVERED_CLEAR, |v| {
            v.is_none_or(|v| v != "0")
        }),
        (baremetal_core::switches::D3D12_DEBUG, |v| {
            v.is_some_and(|v| v != "0")
        }),
        (baremetal_core::switches::D3D12_DRED, |v| {
            v.is_some_and(|v| v != "0")
        }),
        (baremetal_core::switches::D3D12_GBV, |v| {
            v.is_some_and(|v| v != "0")
        }),
        (baremetal_core::switches::D3D12_WARP, |v| {
            v.is_some_and(|v| v != "0")
        }),
        (baremetal_core::switches::DEBUG_FILL_INPUT, |v| v.is_some()),
        (baremetal_core::switches::DEBUG_NO_DEPTH, |v| v.is_some()),
        (baremetal_core::switches::DEBUG_NO_DEPTH_ATTACH, |v| {
            v.is_some()
        }),
        (baremetal_core::switches::DEBUG_ONLY_INDEXED, |v| {
            v.is_some()
        }),
        (baremetal_core::switches::DENSE_ENTRIES, |v| {
            v.is_none_or(|v| v != "0")
        }),
        (baremetal_core::switches::DEPTH_TWINS, |v| {
            v.is_none_or(|v| v != "0")
        }),
        (baremetal_core::switches::DUMP_ALL_SHADERS, |v| v.is_some()),
        (baremetal_core::switches::DUMP_DESC, |v| v.is_some()),
        (baremetal_core::switches::DUMP_STATE, |v| v.is_some()),
        (baremetal_core::switches::FOLLOW_CHANGED, |v| {
            v.is_none_or(|v| v != "0")
        }),
        (baremetal_core::switches::FOLLOW_POOL_VIEWS, |v| {
            v.is_none_or(|v| v != "0")
        }),
        (baremetal_core::switches::GFX_PAGE_TABLE, |v| {
            v.is_none_or(|v| v != "0")
        }),
        (baremetal_core::switches::GPU_TIMING, |v| {
            v.is_some_and(|v| v != "0")
        }),
        (baremetal_core::switches::GUESS_BLEND_ONLY, |v| v.is_some()),
        (baremetal_core::switches::GUESS_GRAPHICS, |v| v.is_some()),
        (baremetal_core::switches::LIST_BINDS_LOCAL, |v| {
            v.is_none_or(|v| v != "0")
        }),
        (baremetal_core::switches::LIST_LOCAL, |v| {
            v.is_none_or(|v| v != "0")
        }),
        (baremetal_core::switches::MAGENTA, |v| v.is_some()),
        (baremetal_core::switches::MESH_FIT, |v| {
            v.is_none_or(|v| v != "0")
        }),
        (baremetal_core::switches::MIRROR_BATCH, |v| {
            v.is_none_or(|v| v != "0")
        }),
        (baremetal_core::switches::MIRROR_CACHE, |v| {
            v.is_none_or(|v| v != "0")
        }),
        (baremetal_core::switches::MIRROR_DEFER, |v| {
            v.is_none_or(|v| v != "0")
        }),
        (baremetal_core::switches::NAMES_SKIP_PROTECTED, |v| {
            v.is_none_or(|v| v != "0")
        }),
        (baremetal_core::switches::NO_COMM_WAVES, |v| {
            number(v, false)
        }),
        (baremetal_core::switches::NO_IF_CONVERT, |v| {
            number(v, false)
        }),
        (baremetal_core::switches::NO_SHADER_CACHE, |v| {
            v.is_some_and(|v| !v.is_empty() && v != "0")
        }),
        (baremetal_core::switches::NO_SHADER_PREWARM, |v| {
            v.is_some_and(|v| !v.is_empty() && v != "0")
        }),
        (baremetal_core::switches::NO_SYNC_LOOPS, |v| {
            number(v, false)
        }),
        (baremetal_core::switches::PASS_TIMING_BY_PROGRAM, |v| {
            v.is_some()
        }),
        (baremetal_core::switches::PLACED_AGAIN, |v| {
            v.is_some_and(|v| v == "1")
        }),
        (baremetal_core::switches::PRESENT_COMPOSITE, |v| {
            number(v, false)
        }),
        (baremetal_core::switches::RECORD_LOADS, |v| {
            v.is_none_or(|v| v != "0")
        }),
        (baremetal_core::switches::RECT_STAGE_IN, |v| {
            v.is_none_or(|v| v != "0")
        }),
        (baremetal_core::switches::SCAN_TARGETS, |v| {
            v.is_some_and(|v| !v.is_empty() && v != "0")
        }),
        (baremetal_core::switches::SKIP_DRAWS_ALTERNATE, |v| {
            v.is_some()
        }),
        (baremetal_core::switches::SUBMIT_TIMING, |v| v.is_some()),
        (baremetal_core::switches::SYNC_PROBES_OFFLOCK, |v| {
            v.is_none_or(|v| v != "0")
        }),
        (baremetal_core::switches::TABLE_CLEAN, |v| {
            v.is_none_or(|v| v != "0")
        }),
        (baremetal_core::switches::TIMER_IDLE, |v| {
            v.is_none_or(|v| v != "0")
        }),
        (baremetal_core::switches::TIMER_NONBLOCK, |v| {
            v.is_none_or(|v| v != "0")
        }),
        (baremetal_core::switches::TRACE_BIND, |v| v.is_some()),
        (baremetal_core::switches::TRACE_DISPATCH_FLAGS, |v| {
            v.is_some()
        }),
        (baremetal_core::switches::TRACE_FLOW_DRAWS, |v| v.is_some()),
        (baremetal_core::switches::TRACE_FORMATS, |v| {
            v.is_some_and(|v| v != "0")
        }),
        (baremetal_core::switches::TRACE_FREED, |v| {
            v.is_some_and(|v| v != "0")
        }),
        (baremetal_core::switches::TRACE_GPU_FAILS, |v| v.is_some()),
        (baremetal_core::switches::TRACE_HOLD, |v| v.is_some()),
        (baremetal_core::switches::TRACE_KIT, |v| v.is_some()),
        (baremetal_core::switches::TRACE_MESH_COUNTS, |v| v.is_some()),
        (baremetal_core::switches::TRACE_PASSES_DUMP_EACH, |v| {
            v.is_some()
        }),
        (baremetal_core::switches::TRACE_PASSES_KEY, |v| {
            number(v, false)
        }),
        (baremetal_core::switches::TRACE_PIPES, |v| v.is_some()),
        (baremetal_core::switches::TRACE_RECORD_WRITERS, |v| {
            v.is_some()
        }),
        (baremetal_core::switches::TRACE_RECTS, |v| v.is_some()),
        (baremetal_core::switches::TRACE_ROOT_SIGNATURES, |v| {
            v.is_some_and(|v| !v.is_empty() && v != "0")
        }),
        (baremetal_core::switches::TRACE_SHADER_CACHE, |v| {
            v.is_some_and(|v| !v.is_empty() && v != "0")
        }),
        (baremetal_core::switches::TRACE_SILENT, |v| number(v, false)),
        (baremetal_core::switches::TRACE_STREAM, |v| v.is_some()),
        (baremetal_core::switches::TRACE_TARGETS, |v| v.is_some()),
        (baremetal_core::switches::TRACE_TEXTURE_SYNC, |v| {
            v.is_some()
        }),
        (baremetal_core::switches::TRACE_TITLE_LOCK, |v| v.is_some()),
        (baremetal_core::switches::TRACE_TWIN, |v| v.is_some()),
        (baremetal_core::switches::TRACE_UNMAPPED_LEVELS, |v| {
            v.is_some()
        }),
        (baremetal_core::switches::TRACE_WARM_FAILS, |v| {
            number(v, false)
        }),
        (baremetal_core::switches::TRACE_WATCH, |v| v.is_some()),
        (baremetal_core::switches::TRACE_WRITES, |v| v.is_some()),
        (baremetal_core::switches::TRACE_XMEM_PROTECT, |v| {
            v.is_some_and(|v| !v.is_empty() && v != "0")
        }),
    ];
    let values = [
        None,
        Some(""),
        Some("0"),
        Some("1"),
        Some("2"),
        Some("00"),
        Some(" 0"),
        Some("true"),
        Some("off"),
    ];
    for (switch, before) in old {
        for value in values {
            let raw = value.map(OsStr::new);
            assert_eq!(switch.on_for(raw), before(raw), "{}={value:?}", switch.name);
        }
    }
}
