//! Safe Rust wrapper around macOS VideoToolbox (`VTDecompressionSession`).
//!
//! Decodes raw Annex-B H.264 streams in-process using Apple hardware acceleration directly
//! into IOSurface-backed `kCVPixelFormatType_420YpCbCr8BiPlanarFullRange` (`420f`)
//! `CVPixelBuffer` handles for zero-copy Metal rendering via `gpui::surface`.
//! CPU pixel readback (`to_rgba` / `to_logical_rgb`) happens lazily only when needed.

use std::ffi::c_void;
use std::sync::Arc;

use image::{RgbImage, RgbaImage};
use tracing::{debug, warn};

use crate::h264_annexb::{
    AnnexBParser, NALU_IDR_SLICE, NALU_NON_IDR_SLICE, NALU_PPS, NALU_SPS, nalu_type,
    pack_avcc_nalu,
};
use crate::viewport::Viewport;

/// Reference-counted handle to an immutable IOSurface-backed macOS `CVPixelBuffer` (`420f`).
/// Safe to share across threads; `CFRetain` / `CFRelease` are atomic.
pub struct SharedPixelBuffer {
    ptr: *mut c_void,
    width: u32,
    height: u32,
}

unsafe impl Send for SharedPixelBuffer {}
unsafe impl Sync for SharedPixelBuffer {}

impl SharedPixelBuffer {
    /// Wrap a newly retained `CVPixelBufferRef` (ownership transferred to `SharedPixelBuffer`).
    ///
    /// # Safety
    /// `ptr` must be a valid non-null retained `CVPixelBufferRef`.
    pub unsafe fn from_retained(ptr: *mut c_void, width: u32, height: u32) -> Self {
        Self { ptr, width, height }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// Return a newly `CFRetain`'d `CVPixelBufferRef` pointer for handoff to `core_video::pixel_buffer::CVPixelBuffer::wrap_under_create_rule`.
    pub fn retain_raw(&self) -> *mut c_void {
        unsafe {
            fgo_vt_pixel_buffer_retain(self.ptr);
        }
        self.ptr
    }

    fn read_pixels(&self, channels: u32) -> Option<Vec<u8>> {
        if self.ptr.is_null() || self.width == 0 || self.height == 0 {
            return None;
        }
        let byte_len = (self.width as usize)
            .checked_mul(self.height as usize)?
            .checked_mul(channels as usize)?;
        let mut buf = vec![0u8; byte_len];
        let mut out_w = 0u32;
        let mut out_h = 0u32;
        let st = unsafe {
            fgo_vt_pixel_buffer_read(
                self.ptr,
                channels,
                buf.as_mut_ptr(),
                buf.len(),
                &mut out_w,
                &mut out_h,
            )
        };
        if st != 0 || out_w != self.width || out_h != self.height {
            return None;
        }
        Some(buf)
    }

    /// Lazily convert this hardware `CVPixelBuffer` into a CPU `RgbaImage`.
    pub fn to_rgba(&self) -> Option<RgbaImage> {
        RgbaImage::from_raw(self.width, self.height, self.read_pixels(4)?)
    }

    /// Lazily convert this hardware `CVPixelBuffer` into a CPU `RgbImage`.
    pub fn to_rgb(&self) -> Option<RgbImage> {
        RgbImage::from_raw(self.width, self.height, self.read_pixels(3)?)
    }

    /// Lazily convert this hardware `CVPixelBuffer` into a normalized `1280×720` `RgbImage`.
    pub fn to_logical_rgb(&self) -> Option<RgbImage> {
        let hd_rgb = self.to_rgb()?;
        let vp = Viewport::from_frame(hd_rgb.width(), hd_rgb.height());
        Some(vp.normalize_owned(hd_rgb))
    }
}

impl Clone for SharedPixelBuffer {
    fn clone(&self) -> Self {
        unsafe {
            fgo_vt_pixel_buffer_retain(self.ptr);
        }
        Self {
            ptr: self.ptr,
            width: self.width,
            height: self.height,
        }
    }
}

impl Drop for SharedPixelBuffer {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe {
                fgo_vt_pixel_buffer_release(self.ptr);
            }
            self.ptr = std::ptr::null_mut();
        }
    }
}

/// Zero-copy decoded frame produced by the VideoToolbox pipeline.
#[derive(Clone)]
pub struct DecodedFrame {
    pub pixel_buffer: SharedPixelBuffer,
}

/// Convert an opaque `RgbaImage` into `RgbImage` (used lazily for OCR / regression export).
pub fn rgba_to_rgb(rgba: &RgbaImage) -> RgbImage {
    let (w, h) = rgba.dimensions();
    let src = rgba.as_raw();
    let mut rgb = Vec::with_capacity((w as usize) * (h as usize) * 3);
    for px in src.chunks_exact(4) {
        rgb.extend_from_slice(&px[..3]);
    }
    RgbImage::from_raw(w, h, rgb).expect("rgba_to_rgb buffer length matches dimensions")
}

/// Convert an opaque `RgbaImage` into a normalized `1280×720` logical `RgbImage`.
pub fn rgba_to_logical_rgb(rgba: &RgbaImage) -> RgbImage {
    let hd_rgb = rgba_to_rgb(rgba);
    let vp = Viewport::from_frame(hd_rgb.width(), hd_rgb.height());
    vp.normalize_owned(hd_rgb)
}

#[repr(C)]
struct FgoVtDecoder {
    _private: [u8; 0],
}

type VtFrameCb = extern "C" fn(
    user_ctx: *mut c_void,
    cv_pixel_buffer: *mut c_void,
    width: u32,
    height: u32,
);

extern "C" {
    fn fgo_vt_pixel_buffer_retain(pb: *mut c_void);
    fn fgo_vt_pixel_buffer_release(pb: *mut c_void);
    fn fgo_vt_pixel_buffer_read(
        pb: *mut c_void,
        channels: u32,
        dst_buf: *mut u8,
        dst_cap: usize,
        out_w: *mut u32,
        out_h: *mut u32,
    ) -> i32;
    fn fgo_vt_decoder_create(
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
    cv_pixel_buffer: *mut c_void,
    width: u32,
    height: u32,
) {
    if user_ctx.is_null() || cv_pixel_buffer.is_null() || width == 0 || height == 0 {
        if !cv_pixel_buffer.is_null() {
            unsafe {
                fgo_vt_pixel_buffer_release(cv_pixel_buffer);
            }
        }
        return;
    }
    let state = unsafe { &mut *(user_ctx as *mut CallbackState) };
    let pixel_buffer = unsafe { SharedPixelBuffer::from_retained(cv_pixel_buffer, width, height) };
    state.frames.push(DecodedFrame { pixel_buffer });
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
        let raw = unsafe { fgo_vt_decoder_create(vt_frame_trampoline, ctx_ptr) };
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

    /// Feed raw Annex-B H.264 bytes from `scrcpy-server` and return any decoded frames.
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

/// Convenience helper for converting a `SharedPixelBuffer` into `(logical_720p, hd_rgb)`.
pub fn pixel_buffer_to_rgb_pair(pb: &SharedPixelBuffer) -> Option<(Arc<RgbImage>, Arc<RgbImage>)> {
    let hd = pb.to_rgb()?;
    let vp = Viewport::from_frame(hd.width(), hd.height());
    let logical = vp.normalize(&hd);
    Some((Arc::new(logical), Arc::new(hd)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scrcpy::resolve_ffmpeg_binary;
    use std::process::Command;

    /// Link-regression guard: the ObjC `vt_decoder.m` object file references Foundation
    /// (`NSConstantIntegerNumber` etc.) through ObjC literals. Any test in this crate links the
    /// static library, so this smoke test fails at link time if the framework is not declared.
    #[test]
    fn ffi_null_pixel_buffer_retain_release_is_noop() {
        unsafe {
            fgo_vt_pixel_buffer_retain(std::ptr::null_mut());
            fgo_vt_pixel_buffer_release(std::ptr::null_mut());
        }
    }

    #[test]
    fn decodes_1080p_h264_into_zero_copy_pixel_buffer_and_lazy_720p() {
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
        assert_eq!((last.pixel_buffer.width(), last.pixel_buffer.height()), (1920, 1080));
        let rgba = last.pixel_buffer.to_rgba().expect("lazy RGBA readback");
        assert_eq!(rgba.dimensions(), (1920, 1080));
        assert_eq!(rgba.get_pixel(0, 0)[3], 255);
        let rgb = last.pixel_buffer.to_rgb().expect("direct RGB readback");
        assert!(rgb.as_raw() == rgba_to_rgb(&rgba).as_raw(), "RGB channel order or stride changed");
        assert!(
            rgba.as_raw().chunks_exact(4).any(|p| p[0] != 0 || p[1] != 0 || p[2] != 0),
            "1080p HD RGBA frame should not be all black"
        );
        let logical = last.pixel_buffer.to_logical_rgb().expect("lazy 720p logical RGB");
        assert_eq!(logical.dimensions(), (1280, 720));
        assert!(
            logical.as_raw().iter().any(|&b| b != 0),
            "lazy 720p logical RGB frame should not be all black"
        );
    }
}
