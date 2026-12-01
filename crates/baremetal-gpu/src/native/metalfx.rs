//! `BAREMETAL_UPSCALER=9-check` (#745): after the title's FidelityFX output pass, MetalFX temporal
//! upscaling runs on the inputs FidelityFX's main pass read, and its output is compared with
//! FidelityFX's (the backend's `metalfx_check`). The title runs FidelityFX (kind 7) and its
//! picture does not change. Unset, the only cost is one switch read per dispatch.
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

/// Whether `BAREMETAL_UPSCALER` asks for the check: `9-check`.
pub(crate) fn is_check(spec: &str) -> bool {
    spec.trim() == "9-check"
}

pub(super) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        baremetal_core::switches::UPSCALER
            .var()
            .is_ok_and(|v| is_check(&v))
    })
}

thread_local! {
    /// The root the main pass read its inputs through, and the list it was recorded in.
    static INPUTS: RefCell<Option<(usize, Vec<Option<Root<Metal>>>)>> = const { RefCell::new(None) };
}

/// After a dispatch was recorded in `l`: keeps the main pass's root, and after the output pass
/// records MetalFX beside it.
pub(super) fn after(l: &mut MetalList) {
    if !on() {
        return;
    }
    let Some(shader) = crate::pipeline::compute_shader(l.pipeline as crate::object::This) else {
        return;
    };
    let key = std::ptr::from_ref(l) as usize;
    match shader.hash.as_str() {
        MAIN => INPUTS.set(Some((key, l.list.compute_args().to_vec()))),
        OUTPUT => {
            let Some((at, inputs)) = INPUTS.take() else {
                return;
            };
            let Some(Some(Root::View(address))) = l.list.compute_args().get(CONSTANTS) else {
                return;
            };
            let mut bytes = [0u8; 0x4c];
            if at == key && super::safe_read(*address as *const u8, &mut bytes) {
                let (constants, root) = (decode(&bytes), l.list.compute_args().to_vec());
                l.list.cmds.push(Cmd::Upscale {
                    constants,
                    inputs,
                    root,
                });
            }
        }
        _ => {}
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
    let (jitter, reset) = (constants.jitter, constants.reset);
    Some(UpscalePass {
        color,
        depth,
        motion,
        output,
        jitter,
        reset,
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

    #[test]
    fn only_9_check_turns_the_check_on() {
        assert!(is_check("9-check"));
        assert!(is_check(" 9-check "));
        for other in ["9", "7", "6", "8", "9check", ""] {
            assert!(!is_check(other), "{other}");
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
