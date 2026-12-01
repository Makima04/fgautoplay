//! 16:9 viewport normalization between physical device pixels and 1280×720 logical space.

use image::imageops::{crop_imm, resize, FilterType};
use image::RgbImage;

use crate::keymap::{LOGIC_HEIGHT, LOGIC_WIDTH};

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
        let (w, h) = raw.dimensions();
        if w == LOGIC_WIDTH && h == LOGIC_HEIGHT && self.border_x == 0 && self.border_y == 0 {
            return raw.clone();
        }
        let cropped = if self.border_x > 0 || self.border_y > 0 {
            crop_imm(raw, self.border_x, self.border_y, self.render_w, self.render_h).to_image()
        } else {
            raw.clone()
        };
        if cropped.width() == LOGIC_WIDTH && cropped.height() == LOGIC_HEIGHT {
            return cropped;
        }
        resize(&cropped, LOGIC_WIDTH, LOGIC_HEIGHT, FilterType::Triangle)
    }

    pub fn to_device(&self, lx: f64, ly: f64) -> (i32, i32) {
        let dx = self.border_x as f64 + lx / self.scale;
        let dy = self.border_y as f64 + ly / self.scale;
        (dx.round() as i32, dy.round() as i32)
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
}
