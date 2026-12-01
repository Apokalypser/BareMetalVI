//! `BAREMETAL_UPSCALER=9` (#745): MetalFX temporal upscaling replaces the title's FidelityFX
//! output. FidelityFX still runs; after its output pass, one MetalFX scaler upscales the inputs
//! FidelityFX read into a private RGB9E5Float texture, and a blit copies it over FidelityFX's
//! R9G9B9E5 output, which post-processing then reads. The mapping is the one `9-check` fitted
//! in world runs (#745): the title's jitter as it is, motion vectors in render pixels (scale 1).
//! If anything fails, FidelityFX's output is left as it was and the host's encoder order is
//! still kept.

use super::*;
use crate::metalfx_temporal::{TemporalDesc, TemporalFrame, TemporalScaler};

type Cb = Retained<ProtocolObject<dyn MTLCommandBuffer>>;

#[derive(Default)]
pub(crate) struct Upscale {
    /// The scaler, what it was made for and its output; command buffers it encoded into that
    /// have not run; sizes and formats MetalFX made no scaler for (not tried again).
    scaler: Option<(TemporalScaler, Retained<ProtocolObject<dyn MTLTexture>>)>,
    flight: Vec<Cb>,
    refused_desc: Option<TemporalDesc>,
    refused: bool,
}

impl Metal {
    /// Encodes `pass` into `cb` (no encoder open on it): `9-check`'s compare, or `9`'s upscale.
    pub(super) fn encode_upscale(
        &self,
        cb: &ProtocolObject<dyn MTLCommandBuffer>,
        pass: &UpscalePass<Rc<Texture>>,
        order: Option<&Order<'_>>,
    ) {
        if !pass.replace {
            return self.encode_upscale_check(cb, pass, order);
        }
        let mut upscale = self.metalfx_upscale.borrow_mut();
        if let Err(error) = upscale.encode(self, cb, pass, order)
            && !std::mem::replace(&mut upscale.refused, true)
        {
            tracing::warn!(%error, "metalfx: FidelityFX's output kept (MetalFX could not run)");
        }
    }
}

impl Upscale {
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
            output_format: MTLPixelFormat::RGB9E5Float,
            // FidelityFX measures its own exposure here, so MetalFX does too (#745).
            auto_exposure: true,
        };
        // FidelityFX's output through a view of MetalFX's format (the host binds it as R32Uint
        // over the same memory), for the copy.
        let target = match fsr.pixelFormat() {
            MTLPixelFormat::RGB9E5Float => fsr.clone(),
            MTLPixelFormat::R32Uint => fsr
                .newTextureViewWithPixelFormat(MTLPixelFormat::RGB9E5Float)
                .ok_or("no R9G9B9E5 view of FidelityFX's output")?,
            other => return Err(format!("FidelityFX's output is {other:?}, not R9G9B9E5")),
        };
        self.flight.retain(|cb| cb.status().0 < 4);
        let made = self.scaler.as_ref().map(|s| *s.0.desc());
        if made != Some(desc) {
            // Never make a scaler while the old one's work is in flight (a scaler made then
            // aborted the process, #745): FidelityFX's output stays until it has run.
            if !self.flight.is_empty() || self.refused_desc == Some(desc) {
                return Ok(());
            }
            self.scaler = None;
            let made = TemporalScaler::new(&m.dev, desc).and_then(|scaler| {
                let output = output(m, desc.output, scaler.usage()[3])?;
                Ok((scaler, output))
            });
            self.scaler = Some(made.inspect_err(|_| self.refused_desc = Some(desc))?);
            tracing::info!(
                ?desc,
                "metalfx: MetalFX temporal upscaling replaces FidelityFX's"
            );
        }
        let fresh = made != Some(desc);
        let (scaler, output) = self.scaler.as_ref().expect("made above");
        // The output is untracked: MetalFX's fence alone orders the copy after it (#745). The
        // gate waits for the encoders before (`Order`) and opens that fence; the closing blit
        // waits for it, copies, and updates `Order`, whose next wave then waits for it.
        let fence = m.dev.newFence().ok_or("no fence")?;
        let gate = Encoding::new(cb.blitCommandEncoder().ok_or("no blit encoder")?);
        if let Some(order) = order {
            order.wait_blit(&gate);
        }
        gate.updateFence(&fence);
        gate.end();
        let frame = TemporalFrame {
            color,
            depth,
            motion,
            output,
            exposure: None,
            jitter: pass.jitter,
            motion_scale: [1.0, 1.0],
            // The title clears depth to 0, the far plane (#745, E1.1).
            depth_reversed: true,
            reset: pass.reset || fresh,
            fence: Some(&fence),
        };
        let encoded = scaler.encode(cb, &frame);
        self.flight.push(cb.retain());
        let blit = Encoding::new(cb.blitCommandEncoder().ok_or("no blit encoder")?);
        blit.waitForFence(&fence);
        if let Some(order) = order {
            order.wait_blit(&blit);
        }
        if encoded.is_ok() {
            let size = MTLSize {
                width: desc.output[0],
                height: desc.output[1],
                depth: 1,
            };
            // SAFETY: both textures are `desc.output` in size, of one format, one mip, one slice.
            unsafe {
                blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                    output, 0, 0, MTLOrigin { x: 0, y: 0, z: 0 }, size,
                    &target, 0, 0, MTLOrigin { x: 0, y: 0, z: 0 },
                );
            }
        }
        if let Some(order) = order {
            order.update_blit(&blit);
            order.barrier();
        }
        blit.end();
        encoded
    }
}

/// MetalFX's output: private, untracked (ordered by the fence), RGB9E5Float, `usage`.
fn output(
    m: &Metal,
    [w, h]: [usize; 2],
    usage: MTLTextureUsage,
) -> Result<Retained<ProtocolObject<dyn MTLTexture>>, String> {
    let format = MTLPixelFormat::RGB9E5Float;
    // SAFETY: a plain 2D descriptor; Metal validates it at creation.
    let td = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            format, w, h, false,
        )
    };
    td.setStorageMode(MTLStorageMode::Private);
    td.setHazardTrackingMode(MTLHazardTrackingMode::Untracked);
    td.setUsage(usage);
    m.dev
        .newTextureWithDescriptor(&td)
        .ok_or("no MetalFX output texture".into())
}

#[cfg(test)]
#[path = "metalfx_upscale_tests.rs"]
mod tests;
