//! Scene phases for scripted runs: a phase is a stretch of presents in one draw class (by the
//! draws a frame: menu, intro, loading, world). `scene phase` lines name each change; `BAREMETAL_PHASE_STOP=<class>:<n>`
//! stops the run (as `--seconds` does) `n` presents after the first phase of that class began
//! (3 = world; a numbered phase can be an extra loading flicker), and
//! `BAREMETAL_PHASE_SHOTS=<class>:<k>,<k>...` dumps presents `k` after it (needs `BAREMETAL_DUMP_PRESENTS`).
//! `BAREMETAL_PHASE_TRACE` logs the draws of every 30th present, to set the classes.

use std::sync::Mutex;

/// Presents a new class must hold before it counts as a phase (loading screens flicker).
const HOLD: u64 = 30;

fn class(draws: u64) -> u8 {
    // Measured 08.12.: start and menu 3 draws, intro 6, loading 10..12, world 1000 and more.
    match draws {
        0..5 => 0,
        5..9 => 1,
        9..500 => 2,
        _ => 3,
    }
}

#[derive(Default)]
struct State {
    recorded: u64,
    phase: u32,
    class: u8,
    start: u64,
    first: [Option<u64>; 4],
    candidate: Option<(u8, u64)>,
    stopped: bool,
}

/// `<phase>:<n>,<n>...`
fn parse(v: &str) -> Option<(u32, Vec<u64>)> {
    let (p, rest) = v.split_once(':')?;
    Some((p.parse().ok()?, rest.split(',').filter_map(|n| n.parse().ok()).collect()))
}

fn spec(name: &str) -> Option<(u32, Vec<u64>)> {
    std::env::var(name).ok().as_deref().and_then(parse)
}

/// Called once a present with the title's draws recorded so far.
pub(crate) fn present(frame: u64, recorded: u64) {
    static STATE: Mutex<Option<State>> = Mutex::new(None);
    static STOP: std::sync::OnceLock<Option<(u32, Vec<u64>)>> = std::sync::OnceLock::new();
    static SHOTS: std::sync::OnceLock<Option<(u32, Vec<u64>)>> = std::sync::OnceLock::new();
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let s = guard.get_or_insert_with(State::default);
    let draws = recorded.saturating_sub(std::mem::replace(&mut s.recorded, recorded));
    static TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *TRACE.get_or_init(|| std::env::var_os("BAREMETAL_PHASE_TRACE").is_some()) && frame % 30 == 0 {
        tracing::info!(frame, draws, "phase trace");
    }
    let c = class(draws);
    if c == s.class {
        s.candidate = None;
    } else {
        let since = match s.candidate {
            Some((cc, f)) if cc == c => f,
            _ => frame,
        };
        s.candidate = Some((c, since));
        if frame - since + 1 >= HOLD {
            s.phase += 1;
            s.class = c;
            s.start = since;
            s.first[c as usize].get_or_insert(since);
            s.candidate = None;
            tracing::info!(phase = s.phase, class = c, from_frame = since, frame, draws, "scene phase");
        }
    }
    let into = |class: u32| s.first.get(class as usize).copied().flatten().map(|f| frame - f);
    if let Some((p, ks)) = SHOTS.get_or_init(|| spec("BAREMETAL_PHASE_SHOTS")) {
        if into(*p).is_some_and(|i| ks.contains(&i)) {
            super::present_dump::also_dump(frame);
        }
    }
    if let Some((p, n)) = STOP.get_or_init(|| spec("BAREMETAL_PHASE_STOP")) {
        if into(*p).zip(n.first()).is_some_and(|(i, n)| i >= *n) && !s.stopped {
            s.stopped = true;
            tracing::warn!(class = *p, frame, "BAREMETAL_PHASE_STOP reached: stopping as --seconds does");
            unsafe extern "C" {
                fn kill(pid: i32, sig: i32) -> i32;
            }
            // SAFETY: signals this process; main's stop-on-signal thread drains the GPU and exits.
            unsafe { kill(std::process::id() as i32, 15) };
        }
    }
}

#[test]
fn phase_spec_and_classes() {
    assert_eq!(parse("3:0,100,300"), Some((3, vec![0, 100, 300])));
    assert_eq!(parse("x:1"), None);
    assert_eq!((class(3), class(6), class(11), class(499), class(500)), (0, 1, 2, 2, 3));
}
