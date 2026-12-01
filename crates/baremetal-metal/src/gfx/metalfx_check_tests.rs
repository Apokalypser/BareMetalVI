//! `BAREMETAL_UPSCALER=9-check` (#745) on synthetic inputs: no title data.

use super::*;
use crate::backend::ComputeBackend;

/// R9G9B9E5 bits of a grey `v` in [0, 1): exponent 15, so a mantissa of `v * 512`.
fn grey9e5(v: f32) -> u32 {
    let m = (v * 512.0).round().min(511.0) as u32;
    m | (m << 9) | (m << 18) | (15 << 27)
}

#[test]
fn texels_decode() {
    assert_eq!(rgb9e5(grey9e5(0.5)), [0.5; 3]);
    let mixed = 1 | (256 << 9) | (511 << 18) | (16 << 27);
    assert_eq!(rgb9e5(mixed), [1.0 / 256.0, 1.0, 511.0 / 256.0]);
    assert_eq!(half(0x3c00), 1.0);
    assert_eq!(half(0xc000), -2.0);
    assert_eq!(half(0x0001), 2f32.powi(-24));
    assert_eq!(half(0xf0e2), -10000.0);
    assert!(half(0x7e00).is_nan());
}

#[test]
fn the_difference_is_tone_mapped_and_leaves_nans_out() {
    let fsr = [grey9e5(0.5), grey9e5(0.5), grey9e5(0.25)];
    // 0.5, 1.0 (tone-mapped 1/3 against 1/2), and a NaN.
    let metalfx = [
        0x3800, 0x3800, 0x3800, 0x3c00, 0x3c00, 0x3c00, 0x3c00, 0, 0x7e00, 0, 0, 0,
    ];
    let (mean, nans) = difference(&fsr, &metalfx);
    assert_eq!(nans, 1);
    assert!(
        (mean - (0.0 + (0.5 - 1.0 / 3.0)) / 2.0).abs() < 1e-6,
        "{mean}"
    );
}

#[test]
fn motion_stats_count_the_marker_apart() {
    // (-10000, -10000) marks a pixel nothing wrote; then (1, -2) and (0, 0.5).
    let rg = [0xf0e2, 0xf0e2, 0x3c00, 0xc000, 0, 0x3800];
    let (marked, mean, max) = motion_stats(&rg);
    assert!((marked - 1.0 / 3.0).abs() < 1e-6);
    assert_eq!((mean, max), ([0.5, 1.25], 2.0));
}

#[test]
fn jitter_candidates_first_then_motion_scales_with_the_fitted_jitter() {
    let first = candidates(None, [1280.0, 720.0]);
    assert_eq!(first.len(), 4);
    assert!(first.iter().all(|c| c.1 == [0.0; 2]));
    let then = candidates(Some([-1.0, 1.0]), [1280.0, 720.0]);
    assert!(then.iter().all(|c| c.0 == [-1.0, 1.0]));
    assert!(then.iter().any(|c| c.1 == [1280.0, 720.0]));
    assert!(then.iter().any(|c| c.1 == [0.0; 2]));
}

const IN: [usize; 2] = [64, 36];
const OUT: [usize; 2] = [96, 54];

/// Detail between the render pixels at `(u, v)` in [0, 1]: two sine waves of 0.4 cycles a pixel.
fn detail(u: f32, v: f32) -> f32 {
    use std::f32::consts::TAU;
    0.5 + 0.2 * (TAU * u * IN[0] as f32 * 0.4).sin() + 0.2 * (TAU * v * IN[1] as f32 * 0.4).sin()
}

fn texture(m: &Metal, format: Format, [w, h]: [usize; 2], bytes: &[u8]) -> Rc<Texture> {
    let t = m
        .create_texture(&TextureDesc::d2(format, w, h))
        .expect("texture");
    m.upload_texture(&t, 0, 0, bytes, bytes.len() / h, bytes.len());
    Rc::new(t)
}

/// The colour a renderer jittered by `j` (render pixels) makes of [`detail`], RGBA16Float.
fn rendered(m: &Metal, j: [f32; 2]) -> Rc<Texture> {
    let h = |v: f32| {
        let b = v.to_bits();
        (((b >> 16) & 0x8000) | ((((b >> 23) & 0xff) - 112) << 10) | ((b >> 13) & 0x3ff)) as u16
    };
    let bytes: Vec<u8> = (0..IN[1])
        .flat_map(|y| (0..IN[0]).map(move |x| (x, y)))
        .flat_map(|(x, y)| {
            let at = [
                (x as f32 + 0.5 + j[0]) / IN[0] as f32,
                (y as f32 + 0.5 + j[1]) / IN[1] as f32,
            ];
            let g = h(detail(at[0], at[1]));
            [g, g, g, h(1.0)].into_iter().flat_map(u16::to_le_bytes)
        })
        .collect();
    texture(m, Format::Rgba16Float, IN, &bytes)
}

/// The check, given FidelityFX's output as the true picture and renders sampled at the pixel
/// centre plus the title's jitter, settles on the mapping MetalFX needs: the jitter negated on
/// both axes (as `metalfx_temporal`'s tests measured).
#[test]
fn the_check_fits_the_jitter_metalfx_needs() {
    let Some(m) = crate::msc::test_resource(Metal::new()) else {
        return;
    };
    let queue = m.create_queue().expect("queue");
    let truth: Vec<u8> = (0..OUT[1])
        .flat_map(|y| (0..OUT[0]).map(move |x| (x, y)))
        .flat_map(|(x, y)| {
            let at = [
                (x as f32 + 0.5) / OUT[0] as f32,
                (y as f32 + 0.5) / OUT[1] as f32,
            ];
            grey9e5(detail(at[0], at[1])).to_le_bytes()
        })
        .collect();
    let output = texture(&m, Format::R32Uint, OUT, &truth);
    let depth = texture(&m, Format::R32Float, IN, &vec![0; IN[0] * IN[1] * 4]);
    let motion = texture(&m, Format::Rg16Float, IN, &vec![0; IN[0] * IN[1] * 4]);
    let mut check = Check::default();
    for n in 0..(JITTER_SNAPSHOTS as u64 + 2) * EVERY {
        let j = [
            (n as f32 * 0.754_877_7).fract() - 0.5,
            (n as f32 * 0.569_840_3).fract() - 0.5,
        ];
        let color = rendered(&m, j);
        let pass = UpscalePass {
            color,
            depth: depth.clone(),
            motion: motion.clone(),
            output: output.clone(),
            jitter: j,
            reset: n == 0,
        };
        let cb = queue.0.commandBuffer().expect("command buffer");
        check.encode(&m, &cb, &pass, None).expect("the check runs");
        cb.commit();
        cb.waitUntilCompleted();
    }
    assert_eq!(check.fitted, Some([-1.0, -1.0]));
    assert_eq!(check.mappings.len(), 7, "the motion candidates follow");
    assert!(check.mappings.iter().all(|c| c.0.0 == [-1.0, -1.0]));
    assert!(
        check.mappings.iter().all(|c| c.1.1 >= 1),
        "compared after the fit too"
    );
    assert_eq!(check.pool.len(), POOL, "with the scalers made at the start");
}
