//! Safe Rust wrapper around macOS VideoToolbox (`VTDecompressionSession` + `VTPixelTransferSession`).
//!
//! Decodes raw Annex-B H.264 streams in-process using Apple hardware acceleration, outputting
//! both the native high-resolution frame (e.g. `1920×1080`) and a hardware-downscaled
//! `1280×720` logical frame for zero-regression compatibility with `fgo-detect`.

use std::ffi::c_void;
use std::slice;
use std::sync::Arc;

use image::RgbImage;
use tracing::{debug, warn};

use crate::h264_annexb::{
    AnnexBParser, NALU_IDR_SLICE, NALU_NON_IDR_SLICE, NALU_PPS, NALU_SPS, nalu_type,
    pack_avcc_nalu,
};
use crate::keymap::{LOGIC_HEIGHT, LOGIC_WIDTH};
use crate::viewport::Viewport;

/// Dual-resolution decoded frame produced by the VideoToolbox pipeline.
#[derive(Clone)]
pub struct DecodedFrame {
    /// Logical `1280×720` frame for `fgo-detect` pixel/template matchers.
    pub logical: Arc<RgbImage>,
    /// Native high-resolution frame (e.g. `1920×1080`) for HD GUI preview and Vision OCR.
    pub hd: Arc<RgbImage>,
}

#[repr(C)]
struct FgoVtDecoder {
    _private: [u8; 0],
}

type VtFrameCb = extern "C" fn(
    user_ctx: *mut c_void,
    hd_rgb: *const u8,
    hd_w: u32,
    hd_h: u32,
    scaled_rgb: *const u8,
    scaled_w: u32,
    scaled_h: u32,
);

extern "C" {
    fn fgo_vt_decoder_create(
        target_w: u32,
        target_h: u32,
        callback: VtFrameCb,
        user_ctx: *mut c_void,
    ) -> *mut FgoVtDecoder;
    fn fgo_vt_decoder_configure(
        dec: *mut FgoVtDecoder,
        sps: *const u8,
        sps_len: usize,
        pps: *const u8,
        pps_len: usize,
    ) -> i32;
    fn fgo_vt_decoder_decode_avcc(
        dec: *mut FgoVtDecoder,
        avcc_data: *const u8,
        avcc_len: usize,
    ) -> i32;
    fn fgo_vt_decoder_destroy(dec: *mut FgoVtDecoder);
}

struct CallbackState {
    frames: Vec<DecodedFrame>,
}

extern "C" fn vt_frame_trampoline(
    user_ctx: *mut c_void,
    hd_rgb: *const u8,
    hd_w: u32,
    hd_h: u32,
    scaled_rgb: *const u8,
    scaled_w: u32,
    scaled_h: u32,
) {
    if user_ctx.is_null() || hd_rgb.is_null() || hd_w == 0 || hd_h == 0 {
        return;
    }
    let state = unsafe { &mut *(user_ctx as *mut CallbackState) };
    let hd_len = (hd_w as usize) * (hd_h as usize) * 3;
    let hd_bytes = unsafe { slice::from_raw_parts(hd_rgb, hd_len) }.to_vec();
    let Some(hd_img) = RgbImage::from_raw(hd_w, hd_h, hd_bytes) else {
        return;
    };
    let hd = Arc::new(hd_img);

    let logical = if !scaled_rgb.is_null() && scaled_w == LOGIC_WIDTH && scaled_h == LOGIC_HEIGHT {
        let sc_len = (scaled_w as usize) * (scaled_h as usize) * 3;
        let sc_bytes = unsafe { slice::from_raw_parts(scaled_rgb, sc_len) }.to_vec();
        match RgbImage::from_raw(scaled_w, scaled_h, sc_bytes) {
            Some(img) => Arc::new(img),
            None => Arc::new(Viewport::from_frame(hd_w, hd_h).normalize(&hd)),
        }
    } else if hd_w == LOGIC_WIDTH && hd_h == LOGIC_HEIGHT {
        Arc::clone(&hd)
    } else {
        Arc::new(Viewport::from_frame(hd_w, hd_h).normalize(&hd))
    };

    state.frames.push(DecodedFrame { logical, hd });
}

/// In-process macOS VideoToolbox H.264 Annex-B hardware decoder.
pub struct VtH264Decoder {
    raw: *mut FgoVtDecoder,
    /// Heap-allocated callback state owned via raw pointer (`Box::into_raw`) so moving
    /// `VtH264Decoder` never invalidates the `user_ctx` pointer held by the C decoder.
    cb_state: *mut CallbackState,
    parser: AnnexBParser,
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
    configured: bool,
    avcc_scratch: Vec<u8>,
}

// `VtH264Decoder` is owned exclusively by a single background reader thread once moved.
unsafe impl Send for VtH264Decoder {}

impl VtH264Decoder {
    pub fn new() -> Result<Self, String> {
        let cb_state = Box::into_raw(Box::new(CallbackState { frames: Vec::new() }));
        let ctx_ptr = cb_state.cast::<c_void>();
        let raw = unsafe {
            fgo_vt_decoder_create(LOGIC_WIDTH, LOGIC_HEIGHT, vt_frame_trampoline, ctx_ptr)
        };
        if raw.is_null() {
            unsafe {
                drop(Box::from_raw(cb_state));
            }
            return Err("fgo_vt_decoder_create returned null".into());
        }
        Ok(Self {
            raw,
            cb_state,
            parser: AnnexBParser::new(),
            sps: None,
            pps: None,
            configured: false,
            avcc_scratch: Vec::with_capacity(256 * 1024),
        })
    }

    /// Feed raw Annex-B H.264 bytes from `scrcpy-server` and return any decoded dual frames.
    pub fn push_annexb(&mut self, bytes: &[u8]) -> Vec<DecodedFrame> {
        let nalus = self.parser.push(bytes);
        for nalu in nalus {
            self.handle_nalu(&nalu);
        }
        // SAFETY: `cb_state` stays valid until `Drop`, and C callbacks complete synchronously
        // during `handle_nalu` above, so taking `frames` here has exclusive access.
        unsafe { std::mem::take(&mut (*self.cb_state).frames) }
    }

    /// Flush any remaining buffered NALU at end-of-stream and return decoded frames.
    pub fn flush(&mut self) -> Vec<DecodedFrame> {
        if let Some(nalu) = self.parser.flush() {
            self.handle_nalu(&nalu);
        }
        unsafe { std::mem::take(&mut (*self.cb_state).frames) }
    }

    fn handle_nalu(&mut self, nalu: &[u8]) {
        if nalu.is_empty() {
            return;
        }
        match nalu_type(nalu) {
            NALU_SPS => {
                if self.sps.as_deref() != Some(nalu) {
                    self.sps = Some(nalu.to_vec());
                    self.configured = false;
                    self.try_configure();
                }
            }
            NALU_PPS => {
                if self.pps.as_deref() != Some(nalu) {
                    self.pps = Some(nalu.to_vec());
                    self.configured = false;
                    self.try_configure();
                }
            }
            NALU_IDR_SLICE | NALU_NON_IDR_SLICE => {
                if !self.configured {
                    self.try_configure();
                    if !self.configured {
                        return;
                    }
                }
                pack_avcc_nalu(nalu, &mut self.avcc_scratch);
                let st = unsafe {
                    fgo_vt_decoder_decode_avcc(
                        self.raw,
                        self.avcc_scratch.as_ptr(),
                        self.avcc_scratch.len(),
                    )
                };
                if st != 0 {
                    debug!(status = st, nalu_len = nalu.len(), "VideoToolbox decode returned non-zero");
                }
            }
            _ => {}
        }
    }

    fn try_configure(&mut self) {
        let (Some(sps), Some(pps)) = (self.sps.as_deref(), self.pps.as_deref()) else {
            return;
        };
        let st = unsafe {
            fgo_vt_decoder_configure(self.raw, sps.as_ptr(), sps.len(), pps.as_ptr(), pps.len())
        };
        if st == 0 {
            self.configured = true;
            debug!(sps_len = sps.len(), pps_len = pps.len(), "VideoToolbox session configured");
        } else {
            warn!(status = st, "VideoToolbox configure failed");
            self.configured = false;
        }
    }
}

impl Drop for VtH264Decoder {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe {
                fgo_vt_decoder_destroy(self.raw);
            }
            self.raw = std::ptr::null_mut();
        }
        if !self.cb_state.is_null() {
            unsafe {
                drop(Box::from_raw(self.cb_state));
            }
            self.cb_state = std::ptr::null_mut();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scrcpy::resolve_ffmpeg_binary;
    use std::process::Command;

    #[test]
    fn decodes_1080p_h264_into_hd_and_720p() {
        let Some(ffmpeg_bin) = resolve_ffmpeg_binary() else {
            return;
        };
        let enc = Command::new(&ffmpeg_bin)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=1920x1080:rate=20",
                "-frames:v",
                "6",
                "-pix_fmt",
                "yuv420p",
                "-c:v",
                "libx264",
                "-profile:v",
                "baseline",
                "-f",
                "h264",
                "pipe:1",
            ])
            .output()
            .expect("spawn ffmpeg encoder for 1080p test");
        assert!(
            enc.status.success(),
            "ffmpeg 1080p encode failed: {}",
            String::from_utf8_lossy(&enc.stderr)
        );

        let mut dec = VtH264Decoder::new().expect("create VideoToolbox decoder");
        let mut frames = Vec::new();
        for chunk in enc.stdout.chunks(4096) {
            frames.extend(dec.push_annexb(chunk));
        }
        frames.extend(dec.flush());

        assert!(!frames.is_empty(), "expected decoded frames from VideoToolbox");
        let last = frames.last().unwrap();
        assert_eq!(last.hd.dimensions(), (1920, 1080));
        assert_eq!(last.logical.dimensions(), (1280, 720));
        assert!(
            last.hd.as_raw().iter().any(|&b| b != 0),
            "1080p HD frame should not be all black"
        );
        assert!(
            last.logical.as_raw().iter().any(|&b| b != 0),
            "720p hardware-scaled logical frame should not be all black"
        );
    }
}
