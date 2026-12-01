//! `BAREMETAL_UPSCALER=9` and `9-check` (#745): after the title's FidelityFX output pass, MetalFX
//! temporal upscaling runs on the inputs FidelityFX's main pass read. With `9` its output
//! replaces FidelityFX's (the backend's `metalfx_upscale`); with `9-check` it is compared with
//! FidelityFX's and the picture does not change (`metalfx_check`). The title runs FidelityFX
//! (kind 7) either way. Unset, the only cost is one switch read per dispatch.
//!
//! What the passes bind, from the E1.1 findings (#745): the main pass `a5c970cce63a623f` reads
//! colour at SRV table 1 entry 3, depth at 1.2 and motion vectors at 1.1; the output pass
//! `39ef10815cb825a0` writes the output at UAV table 0 entry 2, and both take the upscaler's
//! constants as root CBV 3: the jitter in render pixels at +0x18 and the reset flag at +0x48.

use super::glue::MetalList;
use super::list::{Cmd, Root};
use baremetal_backend::resources::GraphicsBackend;
use baremetal_backend::resources::UpscalePass;
use baremetal_metal::metal::Metal;
use std::cell::RefCell;
use std::sync::OnceLock;

/// FidelityFX's main pass, which reads the inputs, and its output pass (#745).
const MAIN: &str = "a5c970cce63a623f";
const OUTPUT: &str = "39ef10815cb825a0";
/// Table entries (root slot, entry) of colour, depth and motion in the main pass, and of the
/// output in the output pass (#745).
const COLOR: (usize, usize) = (1, 3);
const DEPTH: (usize, usize) = (1, 2);
const MOTION: (usize, usize) = (1, 1);
const OUT: (usize, usize) = (0, 2);
/// The root slot of the upscaler's constants (#745).
const CONSTANTS: usize = 3;

/// One frame's upscaler constants.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Constants {
    pub jitter: [f32; 2],
    pub reset: bool,
}

/// Reads the constants: the jitter at +0x18 and the reset flag at +0x48 (#745).
fn decode(bytes: &[u8; 0x4c]) -> Constants {
    let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes"));
    Constants {
        jitter: [f32::from_bits(word(0x18)), f32::from_bits(word(0x1c))],
        reset: word(0x48) != 0,
    }
}

/// What `BAREMETAL_UPSCALER` asks of MetalFX: nothing, the check (`9-check`, false) or the
/// upscale (`9`, true).
pub(crate) fn mode(spec: &str) -> Option<bool> {
    match spec.trim() {
        "9-check" => Some(false),
        "9" => Some(true),
        _ => None,
    }
}

fn asked() -> Option<bool> {
    static MODE: OnceLock<Option<bool>> = OnceLock::new();
    *MODE.get_or_init(|| mode(&baremetal_core::switches::UPSCALER.var().ok()?))
}

pub(super) fn on() -> bool {
    asked().is_some()
}

thread_local! {
    /// The root the main pass read its inputs through, and the list it was recorded in.
    static INPUTS: RefCell<Option<(usize, Vec<Option<Root<Metal>>>)>> = const { RefCell::new(None) };
}

/// What a dispatch of the program `hash`, recorded in list `key`, does to the check when the
/// main pass kept its root in list `kept`.
#[derive(Debug, PartialEq)]
enum Step {
    /// The main pass: keep its root.
    Keep,
    /// The output pass after the main pass in the same list: record MetalFX beside it.
    Record,
    Nothing,
}

fn step(hash: &str, kept: Option<usize>, key: usize) -> Step {
    match hash {
        MAIN => Step::Keep,
        OUTPUT if kept == Some(key) => Step::Record,
        _ => Step::Nothing,
    }
}

/// `Reset` of the list at `key`: a main pass kept from it is forgotten, so a list made again at
/// the same address cannot pair with it.
pub(super) fn forget(key: usize) {
    INPUTS.with_borrow_mut(|kept| kept.take_if(|k| k.0 == key).map(drop));
}

/// The upscaler constants root CBV 3 of `root` points at, as title memory holds them now.
fn constants<B: GraphicsBackend>(root: &[Option<Root<B>>]) -> Option<Constants> {
    let Some(Some(Root::View(address))) = root.get(CONSTANTS) else {
        return None;
    };
    let mut bytes = [0u8; 0x4c];
    super::safe_read(*address as *const u8, &mut bytes).then(|| decode(&bytes))
}

/// After a dispatch was recorded in `l`: keeps the main pass's root, and after the output pass
/// records MetalFX beside it, with the constants as they are when the pass is recorded.
pub(super) fn after(l: &mut MetalList) {
    if !on() {
        return;
    }
    let Some(shader) = crate::pipeline::compute_shader(l.pipeline as crate::object::This) else {
        return;
    };
    let key = std::ptr::from_ref(l) as usize;
    let kept = INPUTS.with_borrow(|kept| kept.as_ref().map(|k| k.0));
    match step(&shader.hash, kept, key) {
        Step::Keep => INPUTS.set(Some((key, l.list.compute_args().to_vec()))),
        Step::Record => {
            let (Some((_, inputs)), root) = (INPUTS.take(), l.list.compute_args().to_vec()) else {
                return;
            };
            if let Some(constants) = constants(&root) {
                l.list.cmds.push(Cmd::Upscale {
                    constants,
                    inputs,
                    root,
                });
            }
        }
        Step::Nothing => {}
    }
}

/// Whether the constants read again at submission are the ones read at recording: PR 3 must
/// know which to use (#745). Counts both, said every 64 submissions and at the first change.
fn compare_at_submission(recorded: Constants, now: Option<Constants>) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static COUNTS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
    let differ = now.is_some_and(|now| now != recorded);
    let n = COUNTS[usize::from(differ)].fetch_add(1, Relaxed) + 1;
    let [same, changed] = [&COUNTS[0], &COUNTS[1]].map(|c| c.load(Relaxed));
    if (differ && n == 1) || (same + changed).is_multiple_of(64) {
        tracing::info!(
            same,
            changed,
            ?recorded,
            ?now,
            "metalfx check: constants at submission"
        );
    }
}

/// The pass for one recorded check, its textures found by `image(root, entry, write)` as the
/// submission binds them; `None` (said once) when one is missing.
pub(super) fn pass<B: GraphicsBackend, T>(
    constants: Constants,
    inputs: &[Option<Root<B>>],
    root: &[Option<Root<B>>],
    image: impl Fn(&[Option<Root<B>>], (usize, usize), bool) -> Option<T>,
) -> Option<UpscalePass<T>> {
    let [color, depth, motion] = [COLOR, DEPTH, MOTION].map(|at| image(inputs, at, false));
    let output = image(root, OUT, true);
    let bound = [&color, &depth, &motion, &output].map(Option::is_some);
    let (Some(color), Some(depth), Some(motion), Some(output)) = (color, depth, motion, output)
    else {
        static SAID: std::sync::Once = std::sync::Once::new();
        let said = "metalfx check: not every texture is bound (colour, depth, motion, output)";
        SAID.call_once(|| tracing::warn!(?bound, "{said}"));
        return None;
    };
    compare_at_submission(constants, self::constants(root));
    let (jitter, reset, replace) = (constants.jitter, constants.reset, asked() == Some(true));
    Some(UpscalePass {
        color,
        depth,
        motion,
        output,
        jitter,
        reset,
        replace,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The constants of the first output pass of a run (#745): no jitter (-0.0) and a reset.
    #[test]
    fn the_jitter_and_reset_are_read_where_the_title_puts_them() {
        let mut bytes = [0u8; 0x4c];
        let words = [
            (0x00, 0x3a08_8889),
            (0x08, 0x3fc0_0000),
            (0x18, 0x8000_0000),
        ];
        let more = [
            (0x1c, 0x8000_0000),
            (0x28, 0x44f0_0000),
            (0x40, 0x780),
            (0x48, 1),
        ];
        for (at, w) in words.into_iter().chain(more) {
            bytes[at..at + 4].copy_from_slice(&u32::to_le_bytes(w));
        }
        let first = decode(&bytes);
        assert_eq!(
            first,
            Constants {
                jitter: [-0.0, -0.0],
                reset: true
            }
        );
        // A later frame: the R2 jitter (0.2451, 0.4302) and no reset.
        bytes[0x18..0x1c].copy_from_slice(&0.2451f32.to_le_bytes());
        bytes[0x1c..0x20].copy_from_slice(&0.4302f32.to_le_bytes());
        bytes[0x48..0x4c].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(
            decode(&bytes),
            Constants {
                jitter: [0.2451, 0.4302],
                reset: false
            }
        );
    }

    /// The output pass records MetalFX only after the main pass in the same list.
    #[test]
    fn the_output_pass_pairs_with_the_main_pass_of_its_list() {
        let (main, output) = ("a5c970cce63a623f", "39ef10815cb825a0");
        assert_eq!(step(main, None, 1), Step::Keep);
        assert_eq!(step(main, Some(2), 1), Step::Keep);
        assert_eq!(step(output, Some(1), 1), Step::Record);
        assert_eq!(
            step(output, Some(2), 1),
            Step::Nothing,
            "another list's main pass"
        );
        assert_eq!(step(output, None, 1), Step::Nothing, "no main pass");
        assert_eq!(step("0123456789abcdef", Some(1), 1), Step::Nothing);
    }

    /// A reset list's kept main pass is forgotten; another list's is not.
    #[test]
    fn a_reset_forgets_the_lists_main_pass() {
        INPUTS.set(Some((1, Vec::new())));
        forget(2);
        assert_eq!(INPUTS.with_borrow(|k| k.as_ref().map(|k| k.0)), Some(1));
        forget(1);
        assert!(INPUTS.with_borrow(Option::is_none));
    }

    #[test]
    fn only_9_and_9_check_turn_metalfx_on() {
        assert_eq!(mode("9-check"), Some(false));
        assert_eq!(mode(" 9-check "), Some(false));
        assert_eq!(mode("9"), Some(true));
        assert_eq!(mode(" 9 "), Some(true));
        for other in ["7", "6", "8", "9check", "99", ""] {
            assert_eq!(mode(other), None, "{other}");
        }
    }

    /// The pass takes the main pass's colour, depth and motion and the output pass's output.
    #[test]
    fn the_pass_takes_each_texture_from_its_entry() {
        let constants = Constants {
            jitter: [0.25, -0.5],
            reset: true,
        };
        let none: Vec<Option<Root<Metal>>> = vec![None; 4];
        let named = |root: &[Option<Root<Metal>>], at: (usize, usize), write: bool| {
            let side = if std::ptr::eq(root, none.as_slice()) {
                "main"
            } else {
                "output"
            };
            Some(format!("{side} {}.{} {write}", at.0, at.1))
        };
        let other: Vec<Option<Root<Metal>>> = vec![None; 4];
        let pass = pass(constants, &none, &other, named).expect("all bound");
        assert_eq!(pass.color, "main 1.3 false");
        assert_eq!(pass.depth, "main 1.2 false");
        assert_eq!(pass.motion, "main 1.1 false");
        assert_eq!(pass.output, "output 0.2 true");
        assert_eq!((pass.jitter, pass.reset), ([0.25, -0.5], true));
        let missing =
            |_: &[Option<Root<Metal>>], at: (usize, usize), _| (at != DEPTH).then_some(());
        assert!(super::pass(constants, &none, &other, missing).is_none());
    }
}
