//! 16:9 viewport normalization between physical device pixels and 1280×720 logical space.

use image::imageops::{crop_imm, resize, FilterType};
use image::RgbImage;

use crate::keymap::{LOGIC_HEIGHT, LOGIC_WIDTH};

fn resize_logical(raw: &RgbImage) -> RgbImage {
    // Use the same triangle kernel with antialiasing on the common 3:2 downscale.
    // The SIMD convolution rounds between passes, so channels may differ by one.
    if raw.dimensions() == (1920, 1080) {
        use fast_image_resize::{images, FilterType::Bilinear, PixelType, ResizeAlg, ResizeOptions, Resizer};
        let src = images::ImageRef::new(raw.width(), raw.height(), raw.as_raw(), PixelType::U8x3)
            .expect("packed RGB8 input");
        let mut dst = images::Image::new(LOGIC_WIDTH, LOGIC_HEIGHT, PixelType::U8x3);
        let opts = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(Bilinear));
        if Resizer::new().resize(&src, &mut dst, &opts).is_ok() {
            return RgbImage::from_raw(LOGIC_WIDTH, LOGIC_HEIGHT, dst.into_vec())
                .expect("packed RGB8 output");
        }
    }
    resize(raw, LOGIC_WIDTH, LOGIC_HEIGHT, FilterType::Triangle)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    pub frame_w: u32,
    pub frame_h: u32,
    pub border_x: u32,
    pub border_y: u32,
    pub render_w: u32,
    pub render_h: u32,
    pub scale: f64,
}

impl Viewport {
    pub fn from_frame(frame_w: u32, frame_h: u32) -> Self {
        let target_aspect = LOGIC_WIDTH as f64 / LOGIC_HEIGHT as f64;
        let actual_aspect = frame_w as f64 / frame_h.max(1) as f64;

        let (render_w, render_h, border_x, border_y) = if (actual_aspect - target_aspect).abs() < 1e-3 {
            (frame_w, frame_h, 0, 0)
        } else if actual_aspect > target_aspect {
            let rw = (frame_h as f64 * target_aspect).round() as u32;
            let bx = (frame_w.saturating_sub(rw)) / 2;
            (rw, frame_h, bx, 0)
        } else {
            let rh = (frame_w as f64 / target_aspect).round() as u32;
            let by = (frame_h.saturating_sub(rh)) / 2;
            (frame_w, rh, 0, by)
        };

        let scale = LOGIC_WIDTH as f64 / render_w.max(1) as f64;
        Self {
            frame_w,
            frame_h,
            border_x,
            border_y,
            render_w,
            render_h,
            scale,
        }
    }

    pub fn normalize(&self, raw: &RgbImage) -> RgbImage {
        let cropped;
        let input = if self.border_x > 0 || self.border_y > 0 {
            cropped = crop_imm(raw, self.border_x, self.border_y, self.render_w, self.render_h).to_image();
            if cropped.dimensions() == (LOGIC_WIDTH, LOGIC_HEIGHT) {
                return cropped;
            }
            &cropped
        } else if raw.dimensions() == (LOGIC_WIDTH, LOGIC_HEIGHT) {
            return raw.clone();
        } else {
            raw
        };
        resize_logical(input)
    }

    /// Zero-copy normalization when `raw` is already `1280×720` with no pillarbox/letterbox.
    pub fn normalize_owned(&self, raw: RgbImage) -> RgbImage {
        let (w, h) = raw.dimensions();
        if w == LOGIC_WIDTH && h == LOGIC_HEIGHT && self.border_x == 0 && self.border_y == 0 {
            return raw;
        }
        self.normalize(&raw)
    }

    pub fn to_device(&self, lx: f64, ly: f64) -> (i32, i32) {
        let dx = self.border_x as f64 + lx / self.scale;
        let dy = self.border_y as f64 + ly / self.scale;
        (dx.round() as i32, dy.round() as i32)
    }

    /// Inverse of [`Self::to_device`]: convert physical device pixel coordinates back into
    /// normalized `1280×720` logical space, stripping any letterbox/pillarbox borders.
    pub fn to_logic(&self, dx: f64, dy: f64) -> (i32, i32) {
        let lx = (dx - self.border_x as f64) * self.scale;
        let ly = (dy - self.border_y as f64) * self.scale;
        (
            lx.round().clamp(0.0, (LOGIC_WIDTH - 1) as f64) as i32,
            ly.round().clamp(0.0, (LOGIC_HEIGHT - 1) as f64) as i32,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_720p() {
        let vp = Viewport::from_frame(1280, 720);
        assert_eq!(vp.border_x, 0);
        assert_eq!(vp.border_y, 0);
        assert!((vp.scale - 1.0).abs() < 1e-6);
        assert_eq!(vp.to_device(640.0, 360.0), (640, 360));
    }

    #[test]
    fn exact_1080p_scale() {
        let vp = Viewport::from_frame(1920, 1080);
        assert_eq!(vp.border_x, 0);
        assert_eq!(vp.border_y, 0);
        assert!((vp.scale - (2.0 / 3.0)).abs() < 1e-6);
        assert_eq!(vp.to_device(640.0, 360.0), (960, 540));
    }

    #[test]
    fn wider_than_16_9_pillarbox() {
        let vp = Viewport::from_frame(2400, 1080);
        assert_eq!(vp.render_w, 1920);
        assert_eq!(vp.border_x, 240);
        assert_eq!(vp.to_device(0.0, 0.0), (240, 0));
    }

    #[test]
    fn to_logic_inverts_to_device_across_resolutions() {
        for (w, h) in [(1280, 720), (1920, 1080), (2400, 1080), (1280, 960)] {
            let vp = Viewport::from_frame(w, h);
            for (lx, ly) in [(0, 0), (73, 573), (640, 360), (1130, 600), (1279, 719)] {
                let (dx, dy) = vp.to_device(lx as f64, ly as f64);
                let (rx, ry) = vp.to_logic(dx as f64, dy as f64);
                assert!(
                    (rx - lx).abs() <= 1 && (ry - ly).abs() <= 1,
                    "{w}x{h}: ({lx},{ly}) -> ({dx},{dy}) -> ({rx},{ry})"
                );
            }
        }
    }
}
