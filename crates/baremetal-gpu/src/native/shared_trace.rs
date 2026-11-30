//! `BAREMETAL_TRACE_SHARED=<every>[,<hash>...]` (diagnostic, off unless set; #14): every
//! `<every>` presents (default 30), and at each present whose targets `BAREMETAL_DUMP_TARGETS`
//! dumps, the buffers that frame's G-buffer work shares, summed whole once the GPU has finished
//! it. Collected while each frame is recorded (and forgotten at a present not summed):
//!
//! - `rd` / `wr`: the buffers the tables of mesh dispatches into five or more targets (the
//!   G-buffer) name, read or unordered-access (the global table's `0.x`, host `:buf` buffers);
//! - `rec` / `cnt`: those dispatches' indirect argument records and count dwords;
//! - `cw`: the unordered-access buffers of compute programs whose hash starts with one of the
//!   `<hash>` given (8 digits or more).
//!
//! At the next present the host waits for every piece of work submitted so far (at most 2 s,
//! once per `<every>` presents), then logs a line per range, the same range once:
//! `SHARED present=<n> t=<s> kind=<kind> label=<slot.entry> progs=<first programs>+<more> at=<addr>
//! len=<bytes> hash=<16 digits> chg=<0|1 against the last sample> nz=<share of non-zero dwords>
//! fmin=<..> fmax=<..> nonfinite=<dwords> bad=<unreadable bytes>`, and `SHAREDSUM` with the counts.
//! `t` counts seconds from the first present, as `BAREMETAL_DUMP_TARGETS` names its files.
//!
//! `BAREMETAL_TRACE_SHARED_DUMP=<dir>,<label>[,<label>...]` also writes each range of those labels
//! (4 MiB or less) whose hash is new to it, as `<dir>/p<present>_<label>_<address>.bin`.
//!
//! `rv` (#14): the first 4 KiB at each root view of those dispatches (label `r<parameter>`).
//! `SHAREDSTATICW present=<n> kind=<kind> prog=<program> count=<n> range=<addr>+<len> off=<..>
//! end=<..>`: GPU copies and unordered-access buffers that wrote into a `1.4` range of 4 KiB or more (the meshlets and
//! indices of the beam's `3ca7b326`) the last summed present saw.
//!
//! `sk` (#14, the beam): the skinned positions a character mesh program reads. Its table entry
//! `1.0` holds at dword 0x54 an offset (low 24 bits, in 16 bytes) into `0.33` or `0.84` (bits
//! 24-25: zero picks `0.33`); there a vertex count, and from byte 32 one position a vertex of 12,
//! 8 or 4 bytes (bits 29 and 28). Each such range is read three times: when the draw is
//! recorded (`rec=`), at the present, before the host waits for the GPU (`pre=`), and once the
//! GPU is done (`hash=`). From the frame's first such draw to its present, the title's stores into
//! `0.33` and `0.84` are watched (`baremetal_platform::watch`, the pages closed again at each
//! piece of work the host commits): `wf=` counts the stores into the range's pages, `SHAREDWATCH`
//! lines give each (microseconds from the first draw, buffer and offset, site as image offset),
//! `SHAREDRUN` lines each commit (queue, lists, and by when the host had seen it complete), so
//! a store into a range between the commit that reads it and its completion shows. With `sk` among
//! the dump labels, a range is also written as `..._rec.bin` or `..._pre.bin` when those differ.

use super::glue::{MetalList, MetalTitle};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

struct Config {
    every: u64,
    writers: Vec<String>,
}

fn parse(v: &str) -> Config {
    let mut parts = v.split(',').map(str::trim);
    let every = parts.next().and_then(|s| s.parse().ok()).filter(|&e| e > 0).unwrap_or(30);
    let writers = parts
        .filter(|h| h.len() >= 8 && h.chars().all(|c| c.is_ascii_hexdigit()))
        .map(str::to_ascii_lowercase)
        .collect();
    Config { every, writers }
}

fn config() -> Option<&'static Config> {
    static C: OnceLock<Option<Config>> = OnceLock::new();
    C.get_or_init(|| std::env::var("BAREMETAL_TRACE_SHARED").ok().filter(|v| !v.is_empty() && v != "0").map(|v| parse(&v)))
        .as_ref()
}

pub(super) fn is_enabled() -> bool {
    config().is_some()
}

/// Whether ranges are collected: from the first present on, with the switch.
static COLLECTING: AtomicBool = AtomicBool::new(false);
/// `BAREMETAL_DUMP_TARGETS` dumped the targets of the frame being presented.
static DUMPED: AtomicBool = AtomicBool::new(false);

pub(super) fn target_dump() {
    DUMPED.store(true, Ordering::Relaxed);
}

/// Whether present `n` is summed: every `every`th, and one whose targets were dumped.
fn sums(n: u64, every: u64, dumped: bool) -> bool {
    dumped || n % every == 0
}

struct Range {
    kind: &'static str,
    label: String,
    progs: Vec<String>,
    /// `sk`: the dword 0x54, count and stride it was found from, and its bytes when recorded.
    info: String,
    rec: Option<Vec<u8>>,
    /// `sk`: the address of the table entry whose dword 0x54 named it.
    cb: u64,
}

/// The skinned-position watch of the frame being collected: the two buffers' pages (host
/// pointers, and their labels and title addresses), its start ([`baremetal_platform::watch::ticks`]),
/// and the commits since (ticks, queue, lists, backend mark, when first seen complete).
#[derive(Default)]
struct Watch {
    ranges: Vec<(usize, usize)>,
    names: Vec<(String, u64)>,
    start: u64,
    runs: Vec<(u64, usize, usize, Option<u64>, Option<u64>)>,
}

static WATCH: Mutex<Option<Watch>> = Mutex::new(None);
/// Ranges the watch could not protect, since the frame's watch began.
static UNPROTECTED: AtomicU64 = AtomicU64::new(0);

/// `0.33` and `0.84` as the last G-buffer draw named them (label, title address, bytes).
static GLOBALS: Mutex<Vec<(String, u64, u64)>> = Mutex::new(Vec::new());
/// GPU work recorded this frame that writes into `0.33` or `0.84`: (kind, program) -> count,
/// buffer, lowest offset and highest end.
static WRITERS: Mutex<BTreeMap<(&'static str, String, String), (u64, u64, u64)>> = Mutex::new(BTreeMap::new());

/// The `1.4` ranges of 4 KiB or more the last summed present saw (address, bytes): the meshlets
/// and indices of `3ca7b326` (smaller ones are other programs' constants, which the title writes
/// with masked stores that Rosetta cannot resume when they fault).
static STATICS: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());
/// GPU work writing into one of [`STATICS`] since the last summed present: (kind, program,
/// range) -> count, lowest offset and highest end.
static STATIC_WRITERS: Mutex<BTreeMap<(&'static str, String, (u64, u64)), (u64, u64, u64)>> = Mutex::new(BTreeMap::new());

/// The title stores into the first 1 KiB of each of [`STATICS`] are watched (pages armed again at
/// each present and commit, the first store into each page each time): `SHAREDSTATICSTORE
/// present=<n> addr=<..> range=<addr>+<len> off=<..> site=<image offset, or host address with
/// bit 63>`, logged at the present after it.
/// Each also where the host's pool mapping shows it, when that is another address (the title may
/// write through any view of the pages): `(watched address, title address, bytes)`.
fn static_heads() -> Vec<(usize, usize)> {
    watched().iter().map(|&(w, _, l)| (w as usize, (w + l.min(1024)) as usize)).collect()
}

static STATIC_VIEWS: Mutex<Vec<(u64, u64, u64)>> = Mutex::new(Vec::new());

fn watched() -> Vec<(u64, u64, u64)> {
    STATIC_VIEWS.lock().unwrap_or_else(|e| e.into_inner()).iter().take(32).copied().collect()
}

/// `ranges` and [`static_heads`], to arm the watch with.
fn with_heads(ranges: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut v = ranges.to_vec();
    v.extend(static_heads());
    v
}

/// Logs the stores in `faults` that fall in a page of [`static_heads`].
fn log_static_stores(n: u64, faults: &[(u64, u64, u64)]) {
    let views = watched();
    let page = baremetal_platform::mem::page_size() as u64;
    for &(_, addr, site) in faults {
        if let Some(&(w, a, l)) = views.iter().find(|&&(w, _, l)| addr / page >= w / page && addr / page <= (w + l.min(1024) - 1) / page) {
            eprintln!("SHAREDSTATICSTORE present={n} addr={addr:#x} range={a:#x}+{l} view={w:#x} off={:#x} site={site:#x}", addr as i64 - w as i64);
        }
    }
}

/// The compute programs recorded in the frame being collected and the two before, for
/// `SHAREDZERO present=<n> range=<addr>+<len> new=<programs of the last two frames the one
/// before did not record>`: logged at the first present that finds one of [`STATICS`] with its
/// first 16 bytes zero (#14: the beam's meshes lose their first 400 bytes, and no title or host
/// store, DirectStorage read, copy or table unordered-access view writes them).
static FRAME_PROGS: Mutex<[std::collections::BTreeSet<String>; 3]> = Mutex::new([const { std::collections::BTreeSet::new() }; 3]);

fn frame_prog(prog: &str) {
    let mut f = FRAME_PROGS.lock().unwrap_or_else(|e| e.into_inner());
    if !f[0].contains(prog) {
        f[0].insert(prog.to_owned());
    }
}

/// At each present: the zero headers among [`STATICS`] (`zeroed` holds those already logged),
/// then the frame sets move on.
fn check_zero_heads(n: u64, zeroed: &mut std::collections::HashSet<u64>) {
    let statics = STATICS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut f = FRAME_PROGS.lock().unwrap_or_else(|e| e.into_inner());
    for (a, l) in statics {
        let mut b = [0u8; 16];
        if !super::safe_read(a as *const u8, &mut b) {
            continue;
        }
        if b.iter().all(|&x| x == 0) {
            if zeroed.insert(a) {
                let new: Vec<&String> = f[0].union(&f[1]).filter(|p| !f[2].contains(*p)).collect();
                eprintln!("SHAREDZERO present={n} range={a:#x}+{l} new={new:?} frame={:?}", f[0]);
            }
        } else {
            zeroed.remove(&a);
        }
    }
    f.rotate_right(1);
    f[0].clear();
}

/// Notes `[addr, addr + len)` against the `1.4` ranges (`len` 0, a root view's: its first byte).
fn note_static_writer(kind: &'static str, prog: &str, addr: u64, len: u64) {
    let len = len.max(1);
    let statics = STATICS.lock().unwrap_or_else(|e| e.into_inner());
    for &(base, size) in statics.iter().filter(|&&(b, l)| addr < b + l && addr + len > b) {
        let mut w = STATIC_WRITERS.lock().unwrap_or_else(|e| e.into_inner());
        let e = w.entry((kind, prog.to_owned(), (base, size))).or_insert((0, u64::MAX, 0));
        e.0 += 1;
        e.1 = e.1.min(addr.saturating_sub(base));
        e.2 = e.2.max((addr + len - base).min(size));
    }
}

/// Work being recorded writes `[addr, addr + len)` (`len` 0: from a root view, length unknown):
/// noted if it falls in `0.33` or `0.84`.
fn note_writer(kind: &'static str, prog: &str, addr: u64, len: u64) -> bool {
    note_static_writer(kind, prog, addr, len);
    let mut hit = false;
    let globals = GLOBALS.lock().unwrap_or_else(|e| e.into_inner());
    for (label, base, size) in globals.iter() {
        if addr < base + size && addr + len.max(1) > *base {
            let off = addr.saturating_sub(*base);
            let mut w = WRITERS.lock().unwrap_or_else(|e| e.into_inner());
            let e = w.entry((kind, prog.to_owned(), label.clone())).or_insert((0, u64::MAX, 0));
            e.0 += 1;
            e.1 = e.1.min(off);
            e.2 = e.2.max((addr + len).saturating_sub(*base).min(*size));
            hit = true;
        }
    }
    hit
}

/// The small buffers of the writers' table slot 1 recorded this frame, (program, entry) ->
/// (title address, bytes): their slot words (dword 0x54 of a reader's entry `1.0`) are read at
/// the present, when the title has surely written them.
static WRITTEN_SLOTS: Mutex<Vec<(String, u64, u64)>> = Mutex::new(Vec::new());

/// Whether `d` looks like a slot word: an offset into `0.84` (bits 24-25 = 1) with bit 30 set,
/// as every reader's in the runs of 30 November.
fn slot_word(d: u32) -> bool {
    d & 0x9f00_0000 == 0x0100_0000 && d & 1 << 30 != 0
}

/// `CopyMemoryToMemoryX` and buffer copies being recorded.
pub(super) fn note_copy(dst: u64, len: u64) {
    if COLLECTING.load(Ordering::Relaxed) {
        note_writer("copy", "-", dst, len);
    }
}

/// The root views of `root` (title addresses) and the unordered-access table buffers in `bufs`,
/// as writers.
fn note_writes(kind: &'static str, prog: &str, root: &[Option<super::list::Root<baremetal_metal::metal::Metal>>], bufs: &[(String, bool, u64, u64)]) -> bool {
    let mut hit = false;
    for r in root.iter().flatten() {
        if let super::list::Root::View(a) = r {
            hit |= note_writer(if kind.starts_with("cs") { "cs-root" } else { "draw-root" }, prog, *a, 0);
        }
    }
    for (_, uav, a, l) in bufs {
        if *uav {
            hit |= note_writer(kind, prog, *a, *l);
        }
    }
    hit
}

/// A writer's slot words: the dwords of its slot-1 buffers of 512 bytes or less that look like one.
fn note_slots(prog: &str, bufs: &[(String, bool, u64, u64)]) {
    let mut slots = WRITTEN_SLOTS.lock().unwrap_or_else(|e| e.into_inner());
    for (label, _, a, l) in bufs.iter().filter(|b| b.0.starts_with("1.") && b.3 <= 512) {
        slots.push((format!("{prog}:{label}"), *a, *l));
    }
}

/// The slot words in the writers' buffers, as title memory holds them now: word -> where.
fn written_slots(t: &MetalTitle, bufs: &[(String, u64, u64)]) -> BTreeMap<u32, String> {
    let mut out = BTreeMap::new();
    for (name, a, l) in bufs {
        let Ok((_, p)) = t.host.resolve(*a, *l) else { continue };
        let mut b = vec![0u8; *l as usize];
        if !super::safe_read(p, &mut b) {
            continue;
        }
        for (i, d) in b.chunks_exact(4).enumerate() {
            let d = u32::from_le_bytes(d.try_into().unwrap());
            if slot_word(d) {
                out.entry(d).or_insert_with(|| format!("{name}@{i}"));
            }
        }
    }
    out
}

fn watching<R>(f: impl FnOnce(&mut Option<Watch>) -> R) -> R {
    f(&mut WATCH.lock().unwrap_or_else(|e| e.into_inner()))
}

/// The host committed `lists` lists of queue `queue` (`mark`: the backend's mark after it;
/// `done`: whether a mark is complete): logged while a watch is on, whose pages close again.
pub(super) fn committed(queue: usize, lists: usize, mark: Option<u64>, done: &dyn Fn(u64) -> bool) {
    if !COLLECTING.load(Ordering::Relaxed) {
        return;
    }
    COMMIT_MARKS.lock().unwrap_or_else(|e| e.into_inner()).push(mark);
    watching(|w| {
        let Some(w) = w else { return };
        let now = baremetal_platform::watch::ticks();
        for r in w.runs.iter_mut().filter(|r| r.4.is_none()) {
            if r.3.is_none_or(&done) {
                r.4 = Some(now);
            }
        }
        w.runs.push((now, queue, lists, mark, None));
        UNPROTECTED.fetch_add(baremetal_platform::watch::watch(&with_heads(&w.ranges)) as u64, Ordering::Relaxed);
    });
}

/// Ticks to microseconds.
fn micros(ticks: u64) -> u64 {
    #[repr(C)]
    #[derive(Default)]
    struct Timebase {
        numer: u32,
        denom: u32,
    }
    unsafe extern "C" {
        fn mach_timebase_info(info: *mut Timebase) -> i32;
    }
    let mut tb = Timebase::default();
    // SAFETY: writes the struct given.
    unsafe { mach_timebase_info(&mut tb) };
    let (n, d) = if tb.denom == 0 { (1, 1) } else { (u64::from(tb.numer), u64::from(tb.denom)) };
    (u128::from(ticks) * u128::from(n) / u128::from(d) / 1000) as u64
}

/// Ends the watch: its commits and stores, for a frame summed, else nothing.
fn end_watch() -> Option<(Watch, Vec<(u64, u64, u64)>, usize)> {
    let w = watching(Option::take)?;
    baremetal_platform::watch::watch(&static_heads());
    let (faults, n) = baremetal_platform::watch::take_faults();
    Some((w, faults, n))
}

/// (address, bytes) -> what names it, for the frame collected.
static RANGES: Mutex<BTreeMap<(u64, u64), Range>> = Mutex::new(BTreeMap::new());

fn note(kind: &'static str, label: String, prog: &str, addr: u64, len: u64) {
    let mut ranges = RANGES.lock().unwrap_or_else(|e| e.into_inner());
    let r = ranges.entry((addr, len)).or_insert(Range { kind, label, progs: Vec::new(), info: String::new(), rec: None, cb: 0 });
    if !r.progs.iter().any(|p| p == prog) {
        r.progs.push(prog.to_owned());
    }
}

/// The first 8 digits of a stage hash as `stage_hashes` gives it (`vertex <hash>`).
fn short(hash: &str) -> &str {
    let h = hash.rsplit(' ').next().unwrap_or(hash);
    &h[..h.len().min(8)]
}

/// A mesh dispatch being recorded: `record` its first indirect record, `stride` and `n` the
/// records of one `ExecuteIndirect`, `count` its count buffer.
pub(super) fn note_mesh(t: &MetalTitle, l: &MetalList, record: Option<u64>, count: Option<u64>, (stride, n): (u32, u32)) {
    if !COLLECTING.load(Ordering::Relaxed) || l.target_keys.len() < 5 {
        return;
    }
    let hashes = super::glue::stage_hashes(l.pipeline);
    let prog = hashes.first().map_or("?", |h| short(h));
    let (root, binding) = l.list.graphics_args();
    let mut limits: Vec<(u8, usize)> = Vec::new();
    if let Some(b) = binding {
        limits.extend(b.table_entries.iter().copied());
        if let Some(ps) = &b.ps {
            limits.extend(ps.table_entries.iter().copied());
        }
    }
    if limits.is_empty() {
        limits.push((255, 0));
    }
    let bufs = t.host.table_buffers(root, &limits);
    {
        let found: Vec<(String, u64, u64)> = bufs.iter().filter(|b| b.0 == "0.33" || b.0 == "0.84").map(|b| (b.0.clone(), b.2, b.3)).collect();
        if !found.is_empty() {
            *GLOBALS.lock().unwrap_or_else(|e| e.into_inner()) = found;
        }
    }
    note_writes("draw", prog, root, &bufs);
    note_entries(t, &format!("draw:{prog}"), root, &limits, &bufs, None);
    let read = |addr: u64, len: u64| -> Option<Vec<u8>> {
        let at = t.host.resolve(addr, len).ok()?.1;
        let mut b = vec![0u8; len as usize];
        super::safe_read(at, &mut b).then_some(b)
    };
    if let Some((addr, len, info, cb)) = skin_range(&bufs, &read) {
        watching(|w| {
            if w.is_some() {
                return;
            }
            let mut n = Watch { start: baremetal_platform::watch::ticks(), ..Default::default() };
            for (label, _, a, l) in bufs.iter().filter(|b| b.0 == "0.33" || b.0 == "0.84") {
                if let Ok((_, p)) = t.host.resolve(*a, *l) {
                    n.ranges.push((p as usize, p as usize + *l as usize));
                    n.names.push((label.clone(), *a));
                }
            }
            let _ = baremetal_platform::watch::take_faults();
            UNPROTECTED.store(baremetal_platform::watch::watch(&with_heads(&n.ranges)) as u64, Ordering::Relaxed);
            *w = Some(n);
        });
        // A control: the entry naming the range is title memory the CPU writes each frame. Its
        // page is watched from the next commit on (24 of them at most).
        watching(|w| {
            if let Some(w) = w
                && let Some((_, cb, _)) = bufs.iter().find(|b| b.0 == "1.0").map(|b| (0, b.2, b.3))
                && w.names.len() < 26
                && !w.names.iter().any(|(l, a)| l == "cb" && *a / 4096 == cb / 4096)
                && let Ok((_, p)) = t.host.resolve(cb, 0x80)
            {
                w.ranges.push((p as usize, p as usize + 0x80));
                w.names.push(("cb".into(), cb));
            }
        });
        let rec = read(addr, len);
        let mut ranges = RANGES.lock().unwrap_or_else(|e| e.into_inner());
        let r = ranges.entry((addr, len)).or_insert(Range { kind: "sk", label: "sk".into(), progs: Vec::new(), info, rec, cb });
        if !r.progs.iter().any(|p| p == prog) {
            r.progs.push(prog.to_owned());
        }
    }
    for (label, uav, addr, len) in bufs {
        note(if uav { "wr" } else { "rd" }, label, prog, addr, len);
    }
    for (i, r) in root.iter().enumerate() {
        if let Some(super::list::Root::View(a)) = r {
            note("rv", format!("r{i}"), prog, *a, 4096);
        }
    }
    if let Some(r) = record {
        // A mesh record is three dwords (group counts).
        note("rec", "-".into(), prog, r, u64::from(stride) * u64::from(n.saturating_sub(1)) + 12);
    }
    if let Some(c) = count {
        note("cnt", "-".into(), prog, c, 4);
    }
}

/// The skinned-position range a draw with tables `bufs` reads (see `sk` above): address, length
/// and what it was found from. `read` gives title memory.
fn skin_range(bufs: &[(String, bool, u64, u64)], read: &dyn Fn(u64, u64) -> Option<Vec<u8>>) -> Option<(u64, u64, String, u64)> {
    let find = |l: &str| bufs.iter().find(|b| b.0 == l).map(|b| (b.2, b.3));
    let (cb, cb_len) = find("1.0")?;
    if cb_len < 0x58 {
        return None;
    }
    let word = u32::from_le_bytes(read(cb + 0x54, 4)?.try_into().ok()?);
    let (base, size) = find(if word & 0x0300_0000 == 0 { "0.33" } else { "0.84" })?;
    let off = u64::from(word & 0x00ff_ffff) << 4;
    if off + 32 > size {
        return None;
    }
    let count = u32::from_le_bytes(read(base + off, 4)?.try_into().ok()?);
    let stride = if word & 1 << 29 != 0 { 12 } else if word & 1 << 28 != 0 { 4 } else { 8 };
    // Positions, then one dword a vertex (the second stream), capped at 1 MiB.
    let len = (32 + u64::from(count) * (stride + 4)).clamp(64, 1 << 20).min(size - off);
    Some((base + off, len, format!("w54={word:08x} n={count} stride={stride} cb={cb:#x}"), cb))
}

/// A compute dispatch the host drops (`why`): its table and root views as writers, as for one
/// that runs (the first 128 entries of each table slot: its program's own are not known).
pub(super) fn note_dropped(t: &MetalTitle, l: &MetalList, why: &str) {
    if !COLLECTING.load(Ordering::Relaxed) {
        return;
    }
    let hashes = super::glue::stage_hashes(l.pipeline);
    let prog = format!("{}:{why}", hashes.first().map_or("?", |h| short(h)));
    frame_prog(&prog);
    let limits: Vec<(u8, usize)> = (0..8).map(|s| (s, 128)).collect();
    let bufs = t.host.table_buffers(l.list.compute_args(), &limits);
    if note_writes("cs-dropped", &prog, l.list.compute_args(), &bufs) {
        note_slots(&prog, &bufs);
    }
}

/// A compute dispatch being recorded (`entries`: its program's table entries per slot): its
/// unordered-access buffers if it is a named writer.
pub(super) fn note_dispatch(t: &MetalTitle, l: &MetalList, entries: Option<&[(u8, usize)]>, how: &str) {
    let Some(c) = config() else { return };
    if !COLLECTING.load(Ordering::Relaxed) {
        return;
    }
    let hashes = super::glue::stage_hashes(l.pipeline);
    {
        let prog = hashes.first().map_or("?", |h| short(h));
        frame_prog(prog);
        let named = c.writers.iter().any(|w| w.starts_with(prog) || prog.starts_with(w.as_str()));
        let bufs = t.host.table_buffers(l.list.compute_args(), entries.unwrap_or_default());
        note_entries(t, &format!("cs:{prog}"), l.list.compute_args(), entries.unwrap_or_default(), &bufs, named.then_some(how));
        if note_writes("cs", prog, l.list.compute_args(), &bufs) {
            note_slots(prog, &bufs);
        }
    }
    if c.writers.is_empty() {
        return;
    }
    let Some(prog) = hashes.iter().map(|h| short(h)).find(|h| c.writers.iter().any(|w| w.starts_with(*h) || h.starts_with(w.as_str()))) else {
        return;
    };
    for (label, uav, addr, len) in t.host.table_buffers(l.list.compute_args(), entries.unwrap_or_default()) {
        if uav {
            note("cw", label, prog, addr, len);
        }
    }
}

/// `SHAREDDISP` (#14): for a named writer (`how` given), per dispatch its grid, root slots and
/// each table entry (heap entry address, 12-byte record, range, `HIT` where it covers a `1.4`
/// range, dwords 0x78..0xb0 of each `.0` entry). For every compute dispatch, its unordered-access
/// entries go to [`PENDING`]; for a G-buffer draw, its `.4` records to [`DRAW_RECS`].
fn note_entries(t: &MetalTitle, who: &str, root: &[Option<super::list::Root<baremetal_metal::metal::Metal>>], limits: &[(u8, usize)], bufs: &[(String, bool, u64, u64)], how: Option<&str>) {
    use super::list::Root;
    let frame = crate::frame::current();
    let step = u64::from(crate::descriptor::increment(0).unwrap_or(32));
    let draw = who.starts_with("draw:");
    let entry = |slot: usize, k: u64| match root.get(slot) {
        Some(Some(Root::Table(h, at))) => Some(h.start + (*at as u64 + k) * step),
        _ => None,
    };
    let record = |ea: u64| {
        let mut rec = [0u8; 12];
        super::safe_read(ea as *const u8, &mut rec).then_some(rec)
    };
    if how.is_none() {
        for (label, uav, _, _) in bufs {
            if (draw && !label.ends_with(".4")) || (!draw && !uav) {
                continue;
            }
            let Some((slot, k)) = label.split_once('.').and_then(|(s, k)| Some((s.parse().ok()?, k.parse().ok()?))) else { continue };
            let Some(ea) = entry(slot, k) else { continue };
            let Some(rec) = record(ea) else { continue };
            let b = bufs.iter().find(|b| &b.0 == label).unwrap();
            let me = format!("{who}:{label}:{}{:#x}+{}", if b.1 { "uav" } else { "srv" }, b.2, b.3);
            if draw {
                DRAW_RECS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default().insert(rec, me);
            } else {
                PENDING.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default().insert(ea, (me, rec, commits(), frame));
            }
        }
        return;
    }
    let statics = STATICS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let (mut slots, mut list) = (Vec::new(), Vec::new());
    for (slot, r) in root.iter().enumerate() {
        match r {
            Some(Root::Constants(c)) => slots.push(format!("{slot}=C[{}]", c.iter().map(|v| format!("{v:x}")).collect::<Vec<_>>().join(" "))),
            Some(Root::View(a)) => slots.push(format!("{slot}=V{a:#x}")),
            Some(Root::Table(h, at)) => {
                slots.push(format!("{slot}=T{:#x}+{at}", h.start));
                let n = limits.iter().filter(|(s, _)| *s as usize == slot).map(|(_, n)| *n).max().unwrap_or(if limits.is_empty() { 24 } else { 0 });
                for k in 0..n.min(h.count.saturating_sub(*at)) as u64 {
                    let ea = h.start + (*at as u64 + k) * step;
                    let Some(rec) = record(ea) else { continue };
                    let label = format!("{slot}.{k}");
                    let b = bufs.iter().find(|b| b.0 == label);
                    let range = b.map_or("-".to_string(), |b| format!("{}{:#x}+{}", if b.1 { "uav" } else { "srv" }, b.2, b.3));
                    if b.is_some_and(|b| b.1) {
                        PENDING.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default().insert(ea, (format!("{who}:{label}:{range}"), rec, commits(), frame));
                    }
                    let hit = b.and_then(|b| statics.iter().find(|&&(a, l)| b.2 < a + l && b.2 + b.3 > a)).map_or(String::new(), |(a, l)| format!(":HIT{a:#x}+{l}"));
                    let mut cb = String::new();
                    if let Some(b) = b.filter(|b| k == 0 && !b.1 && b.3 >= 0xb0)
                        && let Ok((_, p)) = t.host.resolve(b.2, 0xb0)
                    {
                        let mut w = [0u8; 0x38];
                        // SAFETY: inside the resolved 0xb0 bytes; read through safe_read.
                        if super::safe_read(unsafe { p.add(0x78) }, &mut w) {
                            cb = format!(":cb78[{}]", w.chunks(4).map(|c| format!("{:x}", u32::from_le_bytes(c.try_into().unwrap()))).collect::<Vec<_>>().join(" "));
                        }
                    }
                    list.push(format!("{label}@{ea:#x}:rec={}:{range}{hit}{cb}", hex(&rec)));
                }
            }
            None => {}
        }
    }
    eprintln!("SHAREDDISP frame={frame} prog={who} how={} root={} entries={}", how.unwrap_or("-"), slots.join(","), list.join(","));
}

/// Compute unordered-access entries recorded in the last 3 frames: entry address -> who, record,
/// ticks and frame when recorded.
static PENDING: Mutex<Option<HashMap<u64, (String, [u8; 12], u64, u64)>>> = Mutex::new(None);
/// The backend marks after each commit, by commit number (the last 4,096), for `SHAREDRACE`.
static COMMIT_MARKS: Mutex<Vec<Option<u64>>> = Mutex::new(Vec::new());
/// Records G-buffer draws named at a `.4` entry (the meshlets): record -> who.
static DRAW_RECS: Mutex<Option<HashMap<[u8; 12], String>>> = Mutex::new(None);

/// The host writes backend heap entry `entry` with `record` (#14): `SHAREDRACE` when a compute
/// dispatch recorded in the last 3 frames named it as unordered access with another record and
/// the GPU has not finished all work submitted (`idle()` false): that dispatch may still run and
/// write through the new view. `draw=` names a G-buffer draw whose meshlet entry held that record.
/// A named writer's dispatch being prepared for the GPU (after its tables were mirrored again):
/// `SHAREDPREP frame=<n> prog=<name> groups=<..> entries=<label@entry:record:range>,...` for its
/// unordered-access entries, with `CHANGED` where the record differs from the one the dispatch
/// had when recorded (the title rewrote the entry before the host submitted the work).
/// Whether pipeline `name` (its shaders' hashes) has one of the `<hash>` writers, while collecting.
pub(super) fn named(name: &str) -> bool {
    config().is_some_and(|c| COLLECTING.load(Ordering::Relaxed) && c.writers.iter().any(|w| name.contains(w.as_str())))
}

pub(super) fn prepared(name: &str, uavs: &[(String, u64, u64, u64, Option<[u64; 3]>)], groups: &str) {
    let pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = Vec::new();
    for (label, ea, a, l, words) in uavs {
        let mut rec = [0u8; 12];
        if !super::safe_read(*ea as *const u8, &mut rec) {
            continue;
        }
        let changed = pending.as_ref().and_then(|p| p.get(ea)).map_or("unrecorded", |p| if p.1 == rec { "same" } else { "CHANGED" });
        // The backend entry as the GPU will read it: its address and size (a raw buffer's).
        let gpu = words.map_or("-".to_string(), |w| format!("gpu={:#x}+{}{}", w[0], w[2], if w[2] != *l { ":SIZEDIFF" } else { "" }));
        out.push(format!("{label}@{ea:#x}:{}:{a:#x}+{l}:{changed}:{gpu}", hex(&rec)));
    }
    eprintln!("SHAREDPREP frame={} prog={name} groups={groups} entries={}", crate::frame::current(), out.join(","));
}

fn commits() -> u64 {
    COMMIT_MARKS.lock().unwrap_or_else(|e| e.into_inner()).len() as u64
}

pub(super) fn entry_written(entry: u64, record: [u8; 12], idle: &dyn Fn() -> bool, done: &dyn Fn(u64) -> bool) {
    if !COLLECTING.load(Ordering::Relaxed) {
        return;
    }
    let mut p = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    let Some(p) = p.as_mut() else { return };
    let frame = crate::frame::current();
    static PRUNED: AtomicU64 = AtomicU64::new(0);
    if PRUNED.swap(frame, Ordering::Relaxed) != frame {
        p.retain(|_, v| frame.saturating_sub(v.3) <= 3);
    }
    if p.get(&entry).is_some_and(|v| frame.saturating_sub(v.3) > 3) {
        return;
    }
    let Some((who, rec, at, f)) = p.get(&entry).cloned() else { return };
    if rec == record {
        return;
    }
    p.remove(&entry);
    if idle() {
        return;
    }
    static N: AtomicU64 = AtomicU64::new(0);
    if N.fetch_add(1, Ordering::Relaxed) < 50_000 {
        let draw = DRAW_RECS.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|d| d.get(&record).cloned()).unwrap_or_else(|| "-".into());
        // The first commit after the dispatch was recorded: has the GPU finished it?
        let (since, first) = {
            let m = COMMIT_MARKS.lock().unwrap_or_else(|e| e.into_inner());
            let first = m.get(at as usize).map_or("none".to_string(), |k| k.map_or("?".into(), |k| if done(k) { "done".into() } else { "running".into() }));
            (m.len() as u64 - at, first)
        };
        eprintln!("SHAREDRACE frame={frame} entry={entry:#x} by={who} rec={} at_frame={f} commits_since={since} first_after={first} new={} draw={draw}", hex(&rec), hex(&record));
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// What a range holds: a hash of all its bytes, and of its dwords the non-zero share, the
/// finite float range and the count that are not finite floats.
#[derive(Default)]
struct Summary {
    hasher: blake3::Hasher,
    dwords: u64,
    nonzero: u64,
    nonfinite: u64,
    min: f32,
    max: f32,
    bad: u64,
}

impl Summary {
    fn new() -> Self {
        Summary { min: f32::INFINITY, max: f32::NEG_INFINITY, ..Default::default() }
    }

    fn add(&mut self, bytes: &[u8]) {
        self.hasher.update(bytes);
        for d in bytes.chunks_exact(4) {
            let d = u32::from_le_bytes(d.try_into().unwrap());
            self.dwords += 1;
            if d == 0 {
                continue;
            }
            self.nonzero += 1;
            let f = f32::from_bits(d);
            if f.is_finite() {
                self.min = self.min.min(f);
                self.max = self.max.max(f);
            } else {
                self.nonfinite += 1;
            }
        }
    }

    /// Bytes that could not be read: counted, and hashed as their count so a hole shows.
    fn unreadable(&mut self, n: u64) {
        self.bad += n;
        self.hasher.update(&n.to_le_bytes());
    }

    fn line(&self, hash: &str, chg: bool) -> String {
        let nz = self.nonzero as f64 / self.dwords.max(1) as f64;
        let (min, max) = if self.min <= self.max { (self.min, self.max) } else { (0.0, 0.0) };
        format!("hash={hash} chg={} nz={nz:.4} fmin={min:e} fmax={max:e} nonfinite={} bad={}", u8::from(chg), self.nonfinite, self.bad)
    }
}

fn hash_hex(s: &Summary) -> String {
    s.hasher.finalize().to_hex()[..16].to_string()
}

/// Reads `len` bytes at `at` (a host pointer) in pieces, as the GPU left them.
fn summarize(at: u64, len: u64) -> Summary {
    const PIECE: u64 = 1 << 20;
    let mut s = Summary::new();
    let mut buf = vec![0u8; PIECE.min(len) as usize];
    let mut off = 0;
    while off < len {
        let n = PIECE.min(len - off) as usize;
        if super::safe_read((at + off) as *const u8, &mut buf[..n]) {
            s.add(&buf[..n]);
        } else {
            s.unreadable(n as u64);
        }
        off += n as u64;
    }
    s
}

/// `BAREMETAL_TRACE_SHARED_DUMP`: the folder and the labels whose ranges are written.
fn dump_config() -> Option<&'static (String, Vec<String>)> {
    static C: OnceLock<Option<(String, Vec<String>)>> = OnceLock::new();
    C.get_or_init(|| {
        let v = std::env::var("BAREMETAL_TRACE_SHARED_DUMP").ok()?;
        let mut parts = v.split(',').map(str::trim);
        let dir = parts.next().filter(|d| !d.is_empty())?.to_owned();
        Some((dir, parts.filter(|l| !l.is_empty()).map(str::to_owned).collect()))
    })
    .as_ref()
}

fn progs_text(progs: &[String]) -> String {
    let shown = progs.iter().take(3).cloned().collect::<Vec<_>>().join(",");
    match progs.len() {
        0..=3 => shown,
        n => format!("{shown}+{}", n - 3),
    }
}

/// At each present, after it is queued: sum the ranges of the frame presented once its work is
/// done when its turn comes, and start collecting the next frame.
pub(super) fn present(t: &mut MetalTitle) {
    use baremetal_backend::backend::ComputeBackend;
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    static N: AtomicU64 = AtomicU64::new(0);
    static LAST: Mutex<Option<HashMap<(u64, u64), String>>> = Mutex::new(None);
    let Some(c) = config() else { return };
    let start = *START.get_or_init(std::time::Instant::now);
    let n = N.fetch_add(1, Ordering::Relaxed);
    {
        static ZEROED: Mutex<Option<std::collections::HashSet<u64>>> = Mutex::new(None);
        check_zero_heads(n, ZEROED.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default());
    }
    let dumped = DUMPED.swap(false, Ordering::Relaxed);
    if !COLLECTING.swap(true, Ordering::Relaxed) {
        // The first present: no frame collected yet.
    } else if !sums(n, c.every, dumped) {
        let faults = end_watch().map_or_else(|| baremetal_platform::watch::take_faults().0, |(_, f, _)| f);
        log_static_stores(n, &faults);
        WRITERS.lock().unwrap_or_else(|e| e.into_inner()).clear();
        WRITTEN_SLOTS.lock().unwrap_or_else(|e| e.into_inner()).clear();
        RANGES.lock().unwrap_or_else(|e| e.into_inner()).clear();
    } else {
        let read_at = |at: u64, len: u64| {
            let mut b = vec![0u8; len as usize];
            super::safe_read(at as *const u8, &mut b).then_some(b)
        };
        let ptr = |t: &MetalTitle, addr: u64, len: u64| t.host.resolve(addr, len).map_or(addr, |(_, p)| p as u64);
        // The dword 0x54 the range was found from, as it is now (the title may rewrite it).
        let word = |t: &MetalTitle, cb: u64| read_at(ptr(t, cb, 0x58) + 0x54, 4).map_or_else(|| "-".to_string(), |b| format!("{:08x}", u32::from_le_bytes([b[0], b[1], b[2], b[3]])));
        let pre: HashMap<(u64, u64), (Option<Vec<u8>>, String)> = {
            let ranges = RANGES.lock().unwrap_or_else(|e| e.into_inner());
            ranges.iter().filter(|(_, r)| r.kind == "sk").map(|((a, l), r)| ((*a, *l), (read_at(ptr(t, *a, *l), *l), word(t, r.cb)))).collect()
        };
        let began = std::time::Instant::now();
        let mark = t.host.backend.work_mark();
        let mut done = true;
        if let Some(mark) = mark {
            while !t.host.backend.work_done(mark) {
                if began.elapsed().as_millis() > 2000 {
                    done = false;
                    break;
                }
                t.pump();
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        let waited = began.elapsed().as_millis();
        let presented = baremetal_platform::watch::ticks();
        let mark_now = t.host.backend.work_mark();
        let (watch, faults, stores) = end_watch().unwrap_or_else(|| { let (f, k) = baremetal_platform::watch::take_faults(); (Watch::default(), f, k) });
        log_static_stores(n, &faults);
        super::glue::dump_pending_targets(t);
        let ranges = std::mem::take(&mut *RANGES.lock().unwrap_or_else(|e| e.into_inner()));
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        let last = last.get_or_insert_default();
        let secs = start.elapsed().as_secs();
        let (mut changed, mut bytes) = (0, 0u64);
        let slots = written_slots(t, &std::mem::take(&mut *WRITTEN_SLOTS.lock().unwrap_or_else(|e| e.into_inner())));
        let (mut read_slots, mut written_read) = (0usize, 0usize);
        for ((addr, len), r) in &ranges {
            let at = t.host.resolve(*addr, *len).map_or(*addr, |(_, p)| p as u64);
            let s = summarize(at, *len);
            let hash = hash_hex(&s);
            let before = last.insert((*addr, *len), hash.clone());
            let chg = before.as_ref().is_some_and(|h| *h != hash);
            if before.as_ref() != Some(&hash)
                && *len <= 1 << 22
                && let Some((dir, labels)) = dump_config()
                && labels.contains(&r.label)
            {
                let mut bytes = vec![0u8; *len as usize];
                if super::safe_read(at as *const u8, &mut bytes) {
                    super::glue::write_dump(dir, &format!("p{n}_{}_{addr:x}.bin", r.label), &bytes);
                }
            }
            changed += usize::from(chg);
            bytes += len;
            let mut extra = String::new();
            if r.kind == "sk" {
                let h = |b: &Option<Vec<u8>>| b.as_ref().map_or_else(|| "-".to_string(), |b| blake3::hash(b).to_hex()[..16].to_string());
                let (pre, wpre) = pre.get(&(*addr, *len)).cloned().unwrap_or_default();
                let page = baremetal_platform::mem::page_size() as u64;
                // Pages, not bytes: the watch logs the first store into each page.
                let wf = faults.iter().filter(|(_, f, _)| (at / page..=(at + len - 1) / page).contains(&(*f / page))).count();
                let (rh, ph) = (h(&r.rec), h(&pre));
                let w54 = r.info.get(4..12).and_then(|w| u32::from_str_radix(w, 16).ok()).unwrap_or(0);
                let by = slots.get(&w54).cloned().unwrap_or_else(|| "-".into());
                read_slots += 1;
                written_read += usize::from(by != "-");
                // The writers put a count and 0xdeadbeef at the start of a range they fill.
                let head = read_at(at, 8).map_or_else(|| "-".to_string(), |b| format!("{:08x}", u32::from_le_bytes([b[4], b[5], b[6], b[7]])));
                extra = format!(" {} w54pre={wpre} w54done={} rec={rh} pre={ph} wf={wf} written_by={by} mark={head}", r.info, word(t, r.cb));
                if let Some((dir, labels)) = dump_config()
                    && labels.contains(&r.label)
                {
                    for (tag, b, bh) in [("rec", &r.rec, &rh), ("pre", &pre, &ph)] {
                        if let Some(b) = b
                            && *bh != hash
                        {
                            super::glue::write_dump(dir, &format!("p{n}_sk_{addr:x}_{tag}.bin"), b);
                        }
                    }
                }
            }
            eprintln!("SHARED present={n} t={secs} kind={} label={} progs={} at={addr:#x} len={len} {}{extra}", r.kind, r.label, progs_text(&r.progs), s.line(&hash, chg));
        }
        let since = |k: u64| micros(k.saturating_sub(watch.start));
        for (k, (at, q, lists, _, done)) in watch.runs.iter().enumerate() {
            let done = done.map_or_else(|| "-".to_string(), |d| since(d).to_string());
            eprintln!("SHAREDRUN present={n} k={k} us={} queue={q:#x} lists={lists} seen_done_us={done}", since(*at));
        }
        for (when, f, site) in &faults {
            let (buf, off) = watch
                .ranges
                .iter()
                .zip(&watch.names)
                .find(|((s, e), _)| (*s..*e).contains(&(*f as usize)))
                .map_or(("?".to_string(), 0), |((s, _), (l, _))| (l.clone(), *f - *s as u64));
            eprintln!("SHAREDWATCH present={n} us={} buf={buf} off={off:#x} site={site:#x}", since(*when));
        }
        for ((kind, prog, buf), (count, lo, hi)) in std::mem::take(&mut *WRITERS.lock().unwrap_or_else(|e| e.into_inner())) {
            eprintln!("SHAREDWRITER present={n} kind={kind} prog={prog} count={count} buf={buf} off={lo:#x} end={hi:#x}");
        }
        for ((kind, prog, (base, size)), (count, lo, hi)) in std::mem::take(&mut *STATIC_WRITERS.lock().unwrap_or_else(|e| e.into_inner())) {
            eprintln!("SHAREDSTATICW present={n} kind={kind} prog={prog} count={count} range={base:#x}+{size} off={lo:#x} end={hi:#x}");
        }
        let statics: Vec<(u64, u64)> = ranges.iter().filter(|((_, l), r)| r.label == "1.4" && *l >= 4096).map(|(k, _)| *k).collect();
        let mut views = Vec::new();
        for &(a, l) in statics.iter().take(16) {
            views.push((a, a, l));
            if let Ok((_, p)) = t.host.resolve(a, l)
                && p as u64 != a
            {
                views.push((p as u64, a, l));
            }
        }
        eprintln!("SHAREDSTATICVIEWS present={n} {}", views.iter().map(|(w, a, l)| format!("{a:#x}+{l}@{w:#x}")).collect::<Vec<_>>().join(","));
        *STATIC_VIEWS.lock().unwrap_or_else(|e| e.into_inner()) = views;
        *STATICS.lock().unwrap_or_else(|e| e.into_inner()) = statics;
        eprintln!("SHAREDSLOTS present={n} sk_ranges={read_slots} with_writer={written_read} writer_slots={}", slots.len());
        eprintln!("SHAREDWATCHSUM present={n} unprotected={} stores={stores} logged={} runs={} present_us={} work_done_at_present={}", UNPROTECTED.load(Ordering::Relaxed), faults.len(), watch.runs.len(), since(presented), mark_now.is_none_or(|m| t.host.backend.work_done(m)));
        eprintln!(
            "SHAREDSUM present={n} t={secs} dumped={dumped} ranges={} changed={changed} bytes={bytes} gpu_done={done} held={} waited_ms={waited} stores={stores} ms={}",
            ranges.len(),
            t.holds(),
            began.elapsed().as_millis()
        );
    }
    if watching(|w| w.is_none()) {
        baremetal_platform::watch::watch(&static_heads());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_takes_a_period_and_writer_hashes() {
        let c = parse("10,983E9558,caaaa0b4abcd,xyz,123");
        assert_eq!(c.every, 10);
        assert_eq!(c.writers, ["983e9558", "caaaa0b4abcd"]);
        assert_eq!(parse("0").every, 30);
        assert_eq!(parse("").every, 30);
    }

    #[test]
    fn a_summary_counts_dwords_and_tells_changed_bytes_apart() {
        let words = [0u32, 1.5f32.to_bits(), (-2.0f32).to_bits(), f32::NAN.to_bits()];
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        let mut a = Summary::new();
        a.add(&bytes);
        assert_eq!((a.dwords, a.nonzero, a.nonfinite), (4, 3, 1));
        assert_eq!((a.min, a.max), (-2.0, 1.5));
        let line = a.line(&hash_hex(&a), false);
        assert!(line.contains("nz=0.7500 fmin=-2e0 fmax=1.5e0 nonfinite=1 bad=0"), "{line}");
        let mut b = Summary::new();
        let mut other = bytes.clone();
        other[0] = 1;
        b.add(&other);
        assert_ne!(hash_hex(&a), hash_hex(&b));
        assert_eq!(hash_hex(&a).len(), 16);
    }

    #[test]
    fn an_unreadable_piece_changes_the_hash_and_is_counted() {
        let (mut a, mut b) = (Summary::new(), Summary::new());
        a.add(&[0; 8]);
        b.add(&[0; 8]);
        b.unreadable(4096);
        assert_ne!(hash_hex(&a), hash_hex(&b));
        assert!(b.line("x", true).ends_with("chg=1 nz=0.0000 fmin=0e0 fmax=0e0 nonfinite=0 bad=4096"));
    }

    #[test]
    fn summarize_reads_memory_in_pieces() {
        let v: Vec<u8> = (0..3_000_000u32).map(|i| i as u8).collect();
        let mut whole = Summary::new();
        whole.add(&v);
        let s = summarize(v.as_ptr() as u64, v.len() as u64);
        assert_eq!(hash_hex(&s), hash_hex(&whole));
        assert_eq!(s.bad, 0);
    }

    #[test]
    fn a_present_is_summed_in_its_turn_or_when_its_targets_were_dumped() {
        assert!(sums(30, 30, false));
        assert!(!sums(31, 30, false));
        assert!(sums(31, 30, true));
        assert!(sums(7, 1, false));
    }

    #[test]
    fn the_skinned_range_follows_dword_0x54_into_the_buffer_it_picks() {
        let mut mem = HashMap::new();
        // Entry 1.0 at 0x1000: dword 0x54 picks 0.84, offset 0x20 * 16, 12-byte positions.
        mem.insert(0x1054u64, 0x6100_0020u32);
        mem.insert(0x9000 + 0x200, 100);
        let bufs = vec![("1.0".to_string(), false, 0x1000, 0x80), ("0.33".into(), false, 0x5000, 0x1000), ("0.84".into(), false, 0x9000, 0x10000)];
        let read = |a: u64, _| mem.get(&a).map(|w| w.to_le_bytes().to_vec());
        let (at, len, info, _) = skin_range(&bufs, &read).unwrap();
        assert_eq!((at, len), (0x9200, 32 + 100 * 16));
        assert_eq!(info, "w54=61000020 n=100 stride=12 cb=0x1000");
        // Bits 24-25 clear: 0.33; bit 28 alone: 4-byte positions.
        mem.insert(0x1054, 0x1000_0001);
        mem.insert(0x5010, 2);
        let read = |a: u64, _| mem.get(&a).map(|w| w.to_le_bytes().to_vec());
        assert_eq!(skin_range(&bufs, &read).unwrap().0, 0x5010);
        assert_eq!(skin_range(&bufs, &read).unwrap().1, 64);
        assert!(skin_range(&bufs[1..], &read).is_none());
    }

    #[test]
    fn writes_into_a_static_range_are_noted_with_their_extent() {
        *STATICS.lock().unwrap() = vec![(0x1000, 0x100)];
        note_static_writer("copy", "-", 0x1080, 0x200);
        note_static_writer("copy", "-", 0x1010, 0x10);
        note_static_writer("cs", "abc", 0x2000, 0x10);
        note_static_writer("cs-root", "abc", 0x1000, 0);
        let w = std::mem::take(&mut *STATIC_WRITERS.lock().unwrap());
        assert_eq!(w.len(), 2);
        assert_eq!(w[&("cs-root", "abc".to_string(), (0x1000, 0x100))], (1, 0, 1));
        assert_eq!(w[&("copy", "-".to_string(), (0x1000, 0x100))], (2, 0x10, 0x100));
        STATICS.lock().unwrap().clear();
    }

    #[test]
    fn slot_words_name_0_84_with_bit_30() {
        assert!(slot_word(0x410813a9) && slot_word(0x61012baf));
        assert!(!slot_word(0x40000010) && !slot_word(0x01000010) && !slot_word(0x3f800000) && !slot_word(0xc1000000));
    }

    #[test]
    fn programs_and_hashes_are_shortened() {
        assert_eq!(short("vertex 3ca7b326a71d3c52"), "3ca7b326");
        assert_eq!(progs_text(&["a".into(), "b".into(), "c".into(), "d".into(), "e".into()]), "a,b,c+2");
        assert_eq!(progs_text(&["a".into()]), "a");
    }

    #[test]
    fn nothing_is_collected_without_the_switch() {
        assert!(!is_enabled());
        assert!(!COLLECTING.load(Ordering::Relaxed));
    }
}
