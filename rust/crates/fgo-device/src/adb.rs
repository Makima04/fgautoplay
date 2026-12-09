//! ADB device backend with fast raw RGBA screencap (PNG fallback) and bounded auto-reconnect.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::Duration;

use image::RgbImage;
use thiserror::Error;
use tracing::{info, warn};

use crate::keymap::key_pos;
use crate::viewport::Viewport;

pub const DEFAULT_RECONNECT_RETRIES: usize = 3;
pub const DEFAULT_RECONNECT_DELAY_MS: u64 = 500;

#[derive(Debug, Error)]
pub enum DeviceError {
    #[error("device connection error: {0}")]
    Connection(String),
    #[error("screenshot failed: {0}")]
    Screenshot(String),
    #[error("adb command failed: {0}")]
    Command(String),
    #[error("unknown virtual key: {0}")]
    UnknownKey(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub trait DeviceIo: Send {
    fn screenshot(&mut self) -> Result<RgbImage, DeviceError>;
    /// Capture both the `1280×720` logical frame and, when supported (e.g. 1080p Scrcpy),
    /// the native high-resolution frame for sharper Vision OCR.
    fn screenshot_pair(&mut self) -> Result<(RgbImage, Option<RgbImage>), DeviceError> {
        Ok((self.screenshot()?, None))
    }
    fn tap(&mut self, lx: i32, ly: i32) -> Result<(), DeviceError>;
    fn swipe(
        &mut self,
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
        duration_ms: u32,
    ) -> Result<(), DeviceError>;
    fn reconnect(&mut self) -> Result<(), DeviceError>;
}

/// Parse uncompressed Android `screencap` (without `-p`) output into an `RgbImage`.
/// Supports both 12-byte (legacy) and 16-byte (Android 8+ with colorspace) headers.
pub fn parse_raw_screencap(bytes: &[u8]) -> Option<RgbImage> {
    if bytes.len() < 16 {
        return None;
    }
    let w = u32::from_le_bytes(bytes[0..4].try_into().ok()?);
    let h = u32::from_le_bytes(bytes[4..8].try_into().ok()?);
    let fmt = u32::from_le_bytes(bytes[8..12].try_into().ok()?);
    // PixelFormat::RGBA_8888 = 1, RGBX_8888 = 2
    if w == 0 || h == 0 || w > 8192 || h > 8192 || !matches!(fmt, 1 | 2) {
        return None;
    }
    let pixel_bytes = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
    let offset = if bytes.len() == 16 + pixel_bytes {
        16
    } else if bytes.len() == 12 + pixel_bytes {
        12
    } else {
        return None;
    };
    let rgba = &bytes[offset..offset + pixel_bytes];
    let mut rgb = Vec::with_capacity((w as usize) * (h as usize) * 3);
    for px in rgba.chunks_exact(4) {
        rgb.push(px[0]);
        rgb.push(px[1]);
        rgb.push(px[2]);
    }
    RgbImage::from_raw(w, h, rgb)
}

pub struct AdbDevice {
    adb_bin: PathBuf,
    serial: String,
    viewport: Option<Viewport>,
    auto_reconnect: bool,
    reconnect_retries: usize,
    reconnect_delay: Duration,
    /// Cached probe of whether `exec-out screencap` (raw RGBA) works on this device.
    raw_supported: Option<bool>,
}

impl AdbDevice {
    pub fn new(serial: impl Into<String>, project_root: Option<&Path>) -> Self {
        let adb_bin = resolve_adb_binary(project_root);
        Self {
            adb_bin,
            serial: serial.into(),
            viewport: None,
            auto_reconnect: true,
            reconnect_retries: DEFAULT_RECONNECT_RETRIES,
            reconnect_delay: Duration::from_millis(DEFAULT_RECONNECT_DELAY_MS),
            raw_supported: None,
        }
    }

    pub fn serial(&self) -> &str {
        &self.serial
    }

    pub fn viewport(&self) -> Option<Viewport> {
        self.viewport
    }

    pub fn connect(&mut self) -> Result<(), DeviceError> {
        if self.serial.contains(':') && !self.serial.starts_with("emulator-") {
            let out = Command::new(&self.adb_bin)
                .args(["connect", &self.serial])
                .output()?;
            let text = String::from_utf8_lossy(&out.stdout).to_lowercase();
            if !out.status.success()
                || ["unable", "failed", "cannot", "refused"]
                    .iter()
                    .any(|k| text.contains(k))
            {
                return Err(DeviceError::Connection(format!(
                    "adb connect {} failed: {}",
                    self.serial,
                    text.trim()
                )));
            }
        }
        self.raw_supported = None;
        info!(serial = %self.serial, "adb connected (viewport calibrates on first frame)");
        Ok(())
    }

    pub fn press(&mut self, key: &str) -> Result<(i32, i32), DeviceError> {
        let (lx, ly) = key_pos(key).ok_or_else(|| DeviceError::UnknownKey(key.to_string()))?;
        self.tap(lx, ly)?;
        Ok((lx, ly))
    }

    fn capture_raw_rgba(&self) -> Result<RgbImage, DeviceError> {
        let out = Command::new(&self.adb_bin)
            .args(["-s", &self.serial, "exec-out", "screencap"])
            .output()?;
        if !out.status.success() {
            return Err(DeviceError::Screenshot(
                String::from_utf8_lossy(&out.stderr).trim().to_string(),
            ));
        }
        parse_raw_screencap(&out.stdout)
            .ok_or_else(|| DeviceError::Screenshot("raw screencap header mismatch".into()))
    }

    fn capture_png(&self) -> Result<RgbImage, DeviceError> {
        let out = Command::new(&self.adb_bin)
            .args(["-s", &self.serial, "exec-out", "screencap", "-p"])
            .output()?;
        if !out.status.success() || out.stdout.len() < 8 {
            return Err(DeviceError::Screenshot(
                String::from_utf8_lossy(&out.stderr).trim().to_string(),
            ));
        }
        let dyn_img = image::load_from_memory(&out.stdout)
            .map_err(|e| DeviceError::Screenshot(e.to_string()))?;
        Ok(dyn_img.to_rgb8())
    }

    fn capture_frame(&mut self) -> Result<RgbImage, DeviceError> {
        if self.raw_supported == Some(false) {
            return self.capture_png();
        }
        match self.capture_raw_rgba() {
            Ok(img) => {
                if self.raw_supported.is_none() {
                    info!(serial = %self.serial, "using fast raw RGBA screencap");
                }
                self.raw_supported = Some(true);
                Ok(img)
            }
            Err(err) => {
                if self.raw_supported.is_none() {
                    warn!(serial = %self.serial, error = %err, "raw screencap unavailable, caching PNG fallback");
                    self.raw_supported = Some(false);
                }
                self.capture_png()
            }
        }
    }

    fn run_shell(&self, args: &[&str]) -> Result<(), DeviceError> {
        let mut cmd = Command::new(&self.adb_bin);
        cmd.args(["-s", &self.serial, "shell"]).args(args);
        let out = cmd.output()?;
        if !out.status.success() {
            return Err(DeviceError::Command(
                String::from_utf8_lossy(&out.stderr).trim().to_string(),
            ));
        }
        Ok(())
    }
}

impl DeviceIo for AdbDevice {
    fn reconnect(&mut self) -> Result<(), DeviceError> {
        let mut last_err = None;
        for attempt in 1..=self.reconnect_retries {
            match self.connect() {
                Ok(()) => {
                    info!(serial = %self.serial, attempt, "adb reconnected");
                    return Ok(());
                }
                Err(e) => {
                    warn!(serial = %self.serial, attempt, error = %e, "adb reconnect failed");
                    last_err = Some(e);
                    if attempt < self.reconnect_retries && !self.reconnect_delay.is_zero() {
                        thread::sleep(self.reconnect_delay * attempt as u32);
                    }
                }
            }
        }
        Err(last_err.unwrap_or_else(|| DeviceError::Connection("reconnect failed".into())))
    }

    fn screenshot(&mut self) -> Result<RgbImage, DeviceError> {
        let raw = match self.capture_frame() {
            Ok(img) => img,
            Err(e) if self.auto_reconnect => {
                warn!(error = %e, "screenshot failed, attempting reconnect");
                self.reconnect()?;
                self.capture_frame()?
            }
            Err(e) => return Err(e),
        };
        let (w, h) = raw.dimensions();
        let vp = match self.viewport {
            Some(existing) if existing.frame_w == w && existing.frame_h == h => existing,
            _ => {
                let fresh = Viewport::from_frame(w, h);
                self.viewport = Some(fresh);
                fresh
            }
        };
        Ok(vp.normalize(&raw))
    }

    fn tap(&mut self, lx: i32, ly: i32) -> Result<(), DeviceError> {
        let vp = self.viewport.unwrap_or_else(|| Viewport::from_frame(1280, 720));
        let (dx, dy) = vp.to_device(lx as f64, ly as f64);
        let sx = dx.to_string();
        let sy = dy.to_string();
        match self.run_shell(&["input", "tap", &sx, &sy]) {
            Ok(()) => Ok(()),
            Err(e) if self.auto_reconnect => {
                warn!(error = %e, "tap failed, attempting reconnect");
                self.reconnect()?;
                self.run_shell(&["input", "tap", &sx, &sy])
            }
            Err(e) => Err(e),
        }
    }

    fn swipe(
        &mut self,
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
        duration_ms: u32,
    ) -> Result<(), DeviceError> {
        let vp = self.viewport.unwrap_or_else(|| Viewport::from_frame(1280, 720));
        let (dx1, dy1) = vp.to_device(x1 as f64, y1 as f64);
        let (dx2, dy2) = vp.to_device(x2 as f64, y2 as f64);
        let args = [
            "input".to_string(),
            "swipe".to_string(),
            dx1.to_string(),
            dy1.to_string(),
            dx2.to_string(),
            dy2.to_string(),
            duration_ms.to_string(),
        ];
        let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
        match self.run_shell(&refs) {
            Ok(()) => Ok(()),
            Err(e) if self.auto_reconnect => {
                warn!(error = %e, "swipe failed, attempting reconnect");
                self.reconnect()?;
                self.run_shell(&refs)
            }
            Err(e) => Err(e),
        }
    }
}

pub fn resolve_adb_binary(project_root: Option<&Path>) -> PathBuf {
    if let Some(root) = project_root {
        let bundled = root.join("tools").join("platform-tools").join("adb");
        if bundled.is_file() {
            return bundled;
        }
    }
    let cwd_bundled = PathBuf::from("tools/platform-tools/adb");
    if cwd_bundled.is_file() {
        return cwd_bundled;
    }
    PathBuf::from("adb")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_16_byte_and_12_byte_raw_screencap() {
        for hdr_len in [12usize, 16usize] {
            let mut buf = Vec::with_capacity(hdr_len + 2 * 2 * 4);
            buf.extend_from_slice(&2u32.to_le_bytes());
            buf.extend_from_slice(&2u32.to_le_bytes());
            buf.extend_from_slice(&1u32.to_le_bytes());
            if hdr_len == 16 {
                buf.extend_from_slice(&0u32.to_le_bytes());
            }
            for _ in 0..4 {
                buf.extend_from_slice(&[10, 20, 30, 255]);
            }
            let img = parse_raw_screencap(&buf).expect("valid raw screencap");
            assert_eq!(img.dimensions(), (2, 2));
            assert_eq!(img.get_pixel(0, 0).0, [10, 20, 30]);
        }
    }
}
