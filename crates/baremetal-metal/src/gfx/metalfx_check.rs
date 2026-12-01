//! `BAREMETAL_UPSCALER=9-check` (#745): MetalFX temporal upscaling beside the title's FidelityFX,
//! on the inputs FidelityFX read, into textures of its own; the picture stays FidelityFX's.
//! How the title's jitter and motion vectors map onto MetalFX's is measured, not guessed:
//! candidate mappings run side by side, each with its own scaler and history. Every [`EVERY`]
//! frames a centre crop of each candidate's output and of FidelityFX's is copied back and
//! compared, and a `metalfx check` line gives each candidate's mean difference, the NaNs, and
//! what the motion vectors hold.

use super::*;
use crate::metalfx_temporal::{TemporalDesc, TemporalFrame, TemporalScaler};

type RawTexture = Retained<ProtocolObject<dyn MTLTexture>>;
type RawBuffer = Retained<ProtocolObject<dyn MTLBuffer>>;
type Cb = Retained<ProtocolObject<dyn MTLCommandBuffer>>;

/// Frames between compares.
const EVERY: u64 = 64;
/// Compares the jitter candidates get before the closest is kept.
const JITTER_SNAPSHOTS: u32 = 8;
/// The title clears motion vectors to -10000 where nothing wrote them (#745).
const MOTION_MARKER: f32 = -9999.0;

/// A candidate mapping: factors on the title's jitter, and the motion vector scale.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Mapping([f32; 2], [f32; 2]);

/// Four jitter mappings with no motion until one is `fitted`; then motion scales with it, in
/// render pixels per unit: none, pixels with each sign on each axis, and UV (the render size
/// `[w, h]`) with both signs.
fn candidates(fitted: Option<[f32; 2]>, [w, h]: [f32; 2]) -> Vec<Mapping> {
    let signs = [[1.0, 1.0], [-1.0, -1.0], [1.0, -1.0], [-1.0, 1.0]];
    let Some(j) = fitted else {
        return signs.map(|j| Mapping(j, [0.0; 2])).to_vec();
    };
    let scales = [[0.0; 2]]
        .into_iter()
        .chain(signs)
        .chain([[w, h], [-w, -h]]);
    scales.map(|m| Mapping(j, m)).collect()
}

/// Scalers made at the start: the candidates' mappings change in place, with a reset, as
/// a scaler made later in a world run aborted the process inside MetalFX (an MPS assertion,
/// "device may not be nil", #745).
const POOL: usize = 7;

#[derive(Default)]
pub(crate) struct Check {
    frame: u64,
    desc: Option<TemporalDesc>,
    /// Each candidate's scaler and output.
    pool: Vec<(TemporalScaler, RawTexture)>,
    /// The candidates' mappings, each with its mean differences summed and their count.
    mappings: Vec<(Mapping, (f64, u32))>,
    /// Bumped when the mappings change: a copy of others is not counted.
    generation: u64,
    fitted: Option<[f32; 2]>,
    /// A compare's command buffer, generation and copies: FidelityFX's, the motion vectors',
    /// then each candidate's.
    pending: Option<(Cb, u64, Vec<RawBuffer>)>,
    refused: bool,
}

impl Metal {
    /// Runs the check on `pass` into `cb`, no encoder open on it; the title's work is unchanged.
    pub(super) fn encode_upscale_check(
        &self,
        cb: &ProtocolObject<dyn MTLCommandBuffer>,
        pass: &UpscalePass<Rc<Texture>>,
        order: Option<&Order<'_>>,
    ) {
        let mut check = self.metalfx.borrow_mut();
        if let Err(error) = check.encode(self, cb, pass, order)
            && !std::mem::replace(&mut check.refused, true)
        {
            tracing::warn!(%error, "metalfx check: MetalFX could not run beside FidelityFX");
        }
    }
}

/// The fence ordering the command buffer's encoders (`Order`), once one has updated it.
fn fence<'a>(order: Option<&'a Order<'_>>) -> Option<&'a ProtocolObject<dyn MTLFence>> {
    let (fence, started) = order?.single.as_ref()?;
    started.get().then_some(&**fence)
}

impl Check {
    fn encode(
        &mut self,
        m: &Metal,
        cb: &ProtocolObject<dyn MTLCommandBuffer>,
        pass: &UpscalePass<Rc<Texture>>,
        order: Option<&Order<'_>>,
    ) -> Result<(), String> {
        let [color, depth, motion, fsr] = [&pass.color, &pass.depth, &pass.motion, &pass.output];
        let [color, depth, motion, fsr] = [&color.tex, &depth.tex, &motion.tex, &fsr.tex];
        let desc = TemporalDesc {
            input: [color.width(), color.height()],
            output: [fsr.width(), fsr.height()],
            color: color.pixelFormat(),
            depth: depth.pixelFormat(),
            motion: motion.pixelFormat(),
            output_format: MTLPixelFormat::RGBA16Float,
            // FidelityFX measures its own exposure here (#745), so MetalFX does too.
            auto_exposure: true,
        };
        self.frame += 1;
        let generation = self.generation;
        if let Some((done, made, copies)) = self.pending.take_if(|p| p.0.status().0 >= 4)
            && done.status() == MTLCommandBufferStatus::Completed
            && made == generation
        {
            self.report(&copies);
        }
        if self.desc != Some(desc) {
            self.pool = (0..POOL)
                .map(|_| {
                    let scaler = TemporalScaler::new(&m.dev, desc)?;
                    let output = private(m, desc.output, scaler.usage()[3])?;
                    Ok((scaler, output))
                })
                .collect::<Result<_, String>>()?;
            self.desc = Some(desc);
            self.mappings.clear();
            tracing::info!(?desc, "metalfx check: MetalFX scalers made");
        }
        let fresh = self.mappings.is_empty();
        if fresh {
            let render = desc.input.map(|v| v as f32);
            let next = candidates(self.fitted, render).into_iter().take(POOL);
            self.mappings = next.map(|mapping| (mapping, (0.0, 0))).collect();
            self.generation += 1;
        }
        for ((scaler, output), (mapping, _)) in self.pool.iter().zip(&self.mappings) {
            let Mapping([jx, jy], motion_scale) = *mapping;
            let frame = TemporalFrame {
                color,
                depth,
                motion,
                output,
                exposure: None,
                jitter: [jx * pass.jitter[0], jy * pass.jitter[1]],
                motion_scale,
                depth_reversed: true,
                reset: pass.reset || fresh,
                fence: fence(order),
            };
            scaler.encode(cb, &frame)?;
        }
        if self.frame.is_multiple_of(EVERY) && self.pending.is_none() {
            let blit = Encoding::new(cb.blitCommandEncoder().ok_or("no blit encoder")?);
            if let Some(f) = fence(order) {
                blit.waitForFence(f);
            }
            let outputs = self.pool.iter().take(self.mappings.len()).map(|c| &c.1);
            let copies = [fsr, motion]
                .into_iter()
                .chain(outputs)
                .map(|t| crop(m, &blit, t));
            let copies = copies.collect::<Result<_, String>>()?;
            if let Some((f, _)) = order.and_then(|o| o.single.as_ref()) {
                blit.updateFence(f);
            }
            blit.end();
            self.pending = Some((cb.retain(), self.generation, copies));
        }
        Ok(())
    }

    /// Compares a finished copy and logs it; after [`JITTER_SNAPSHOTS`] keeps the best jitter.
    fn report(&mut self, copies: &[RawBuffer]) {
        let fsr = words::<u32>(&copies[0]);
        let mut nans = 0;
        let means: Vec<f64> = (self.mappings.iter_mut().zip(&copies[2..]))
            .map(|((_, score), copy)| {
                let (mean, nan) = difference(fsr, words::<u16>(copy));
                nans += nan;
                *score = (score.0 + mean, score.1 + 1);
                mean
            })
            .collect();
        let score = |c: &(Mapping, (f64, u32))| c.1.0 / f64::from(c.1.1);
        let best = (self.mappings.iter())
            .min_by(|a, b| score(a).total_cmp(&score(b)))
            .map(|c| c.0);
        let mappings: Vec<_> = self.mappings.iter().map(|c| c.0).collect();
        tracing::info!(
            frame = self.frame,
            fitted_jitter = ?self.fitted,
            ?mappings,
            ?means,
            nans,
            ?best,
            motion_marked_mean_max = ?motion_stats(words::<u16>(&copies[1])),
            "metalfx check"
        );
        let compares = self.mappings.first().map_or(0, |c| c.1.1);
        if self.fitted.is_none() && compares >= JITTER_SNAPSHOTS {
            self.fitted = best.map(|b| b.0);
            tracing::info!(jitter = ?self.fitted, "metalfx check: jitter mapping fitted");
            self.mappings.clear();
        }
    }
}

/// A private RGBA16Float texture of `size` with `usage`, for a candidate's output.
fn private(m: &Metal, [w, h]: [usize; 2], usage: MTLTextureUsage) -> Result<RawTexture, String> {
    let format = MTLPixelFormat::RGBA16Float;
    // SAFETY: a plain 2D descriptor; Metal validates it at creation.
    let td = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            format, w, h, false,
        )
    };
    td.setStorageMode(MTLStorageMode::Private);
    td.setUsage(usage | MTLTextureUsage::ShaderRead);
    m.dev
        .newTextureWithDescriptor(&td)
        .ok_or("no output texture".into())
}

/// Copies the centre half of `t` (both ways) into a new shared buffer. Its texels are 4 bytes
/// (R9G9B9E5 or R32Uint, RG16Float) or 8 (RGBA16Float).
fn crop(
    m: &Metal,
    blit: &Encoding<ProtocolObject<dyn MTLBlitCommandEncoder>>,
    t: &RawTexture,
) -> Result<RawBuffer, String> {
    use MTLPixelFormat as F;
    let texel = match t.pixelFormat() {
        F::RGB9E5Float | F::R32Uint | F::RG16Float => 4,
        F::RGBA16Float => 8,
        other => return Err(format!("{other:?} is not a format the check compares")),
    };
    let [w, h] = [t.width() / 2, t.height() / 2];
    let shared = MTLResourceOptions::StorageModeShared;
    let buffer = m
        .dev
        .newBufferWithLength_options(w * h * texel, shared)
        .ok_or("no buffer")?;
    // SAFETY: the crop lies inside `t`, and the buffer holds all of it.
    unsafe {
        blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toBuffer_destinationOffset_destinationBytesPerRow_destinationBytesPerImage(
            t, 0, 0, MTLOrigin { x: w / 2, y: h / 2, z: 0 }, MTLSize { width: w, height: h, depth: 1 },
            &buffer, 0, w * texel, w * h * texel,
        );
    }
    Ok(buffer)
}

/// A finished shared buffer's contents as `T`s.
fn words<T>(b: &RawBuffer) -> &[T] {
    let n = b.length() / size_of::<T>();
    // SAFETY: a shared buffer the GPU has finished writing, `T` a plain integer.
    unsafe { std::slice::from_raw_parts(b.contents().as_ptr().cast(), n) }
}

/// The value of half-float bits.
fn half(h: u16) -> f32 {
    let (exp, man) = ((h >> 10) & 0x1f, f32::from(h & 0x3ff));
    let v = match exp {
        0 => man * 2f32.powi(-24),
        31 if man == 0.0 => f32::INFINITY,
        31 => f32::NAN,
        _ => (1.0 + man / 1024.0) * 2f32.powi(i32::from(exp) - 15),
    };
    if h >> 15 == 1 { -v } else { v }
}

/// The colour of a shared-exponent R9G9B9E5 texel.
fn rgb9e5(w: u32) -> [f32; 3] {
    let scale = 2f32.powi((w >> 27) as i32 - 15 - 9);
    [0, 9, 18].map(|shift| ((w >> shift) & 0x1ff) as f32 * scale)
}

/// The mean difference of tone-mapped colours (`x / (1 + x)` a channel) between FidelityFX's
/// R9G9B9E5 texels and MetalFX's RGBA16Float ones, and the MetalFX texels holding a NaN (left
/// out of the mean).
fn difference(fsr: &[u32], metalfx: &[u16]) -> (f64, u32) {
    let tone = |x: f32| f64::from(x.max(0.0) / (1.0 + x.max(0.0)));
    let (mut sum, mut n, mut nans) = (0.0, 0u64, 0);
    for (&f, m) in fsr.iter().zip(metalfx.chunks_exact(4)) {
        let (f, m) = (rgb9e5(f), [half(m[0]), half(m[1]), half(m[2])]);
        if m.iter().any(|v| v.is_nan()) {
            nans += 1;
            continue;
        }
        sum += (0..3).map(|c| (tone(f[c]) - tone(m[c])).abs()).sum::<f64>() / 3.0;
        n += 1;
    }
    (sum / n.max(1) as f64, nans)
}

/// What RG16Float motion vectors hold: the share of marked pixels, then of the others the mean
/// absolute x and y and the largest absolute component.
fn motion_stats(rg: &[u16]) -> (f32, [f32; 2], f32) {
    let (mut marked, mut sum, mut max, mut n) = (0, [0f64; 2], 0f32, 0);
    for v in rg.chunks_exact(2) {
        let [x, y] = [half(v[0]), half(v[1])];
        if x <= MOTION_MARKER || y <= MOTION_MARKER {
            marked += 1;
            continue;
        }
        sum = [sum[0] + f64::from(x.abs()), sum[1] + f64::from(y.abs())];
        (max, n) = (max.max(x.abs()).max(y.abs()), n + 1);
    }
    let mean = sum.map(|s| (s / f64::from(n.max(1))) as f32);
    (marked as f32 / (marked + n).max(1) as f32, mean, max)
}

#[cfg(test)]
#[path = "metalfx_check_tests.rs"]
mod tests;
