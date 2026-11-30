//! The Metal backend's switches: each switch this crate reads with `Switch::on` follows the one on/off rule of the
//! registry (#513): `1`, `true` or `on` is on, `0`, `false` or `off` is off, unset is the default.

use std::ffi::OsStr;

use baremetal_core::switches::{self as switches, Kind, Switch};

/// The switches this crate reads with `on()` or `switch_on!`.
const READ_WITH_ON: &[Switch] = &[
    switches::BUFFER_FAST,
    switches::COMPUTE_BATCH_GATES,
    switches::COMPUTE_BUFFER_BARRIERS,
    switches::CONCURRENT_COMPUTE,
    switches::COUNT_GREEN,
    switches::DEBUG_MESH_DEPTH_ONLY,
    switches::DENSE_ENTRIES,
    switches::FENCE_ON_BARRIER,
    switches::METAL_REQUEST_RESIDENCY,
    switches::MSC_UNALIGNED_TYPED,
    switches::NO_PIPELINE_ARCHIVE,
    switches::PASS_TIMING,
    switches::REPORT_HDR,
    switches::TRACE_ARCHIVE,
    switches::TRACE_COMMITS,
    switches::TRACE_FRAME_TIME,
    switches::TRACE_GATE,
    switches::TRACE_RESIDENCY,
];

#[test]
fn switches_read_with_on_follow_the_one_rule() {
    for s in READ_WITH_ON {
        let on = |v: &str| s.on_for(Some(OsStr::new(v)));
        if s.kind == Kind::Bool {
            assert!(on("1") && on("true") && on("on"), "{}", s.name);
            assert!(!on("0") && !on("false") && !on("off"), "{}", s.name);
            assert_eq!(s.on_for(None), s.default == "on", "{}", s.name);
            assert_eq!(
                on(""),
                s.default == "on",
                "{}: empty is the default",
                s.name
            );
        } else {
            // A value switch read with on() is on when set, whatever the value.
            assert!(on("0") && !s.on_for(None), "{}", s.name);
        }
    }
}
