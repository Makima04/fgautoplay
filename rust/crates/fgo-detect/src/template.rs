//! Pure-Rust fast TM_SQDIFF_NORMED template matching with 4× coarse-to-fine pyramid
//! and optional alpha mask. Zero C++ / OpenCV dependencies.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use image::{GenericImageView, RgbImage};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const DEFAULT_THRESHOLD: f64 = 0.05;
const PYRAMID_STEP: usize = 4;
const COARSE_TOP_K: usize = 8;
const COARSE_TOP_K_MASKED: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub x1: u32,
    pub y1: u32,
    pub x2: u32,
    pub y2: u32,
}

impl Rect {
    pub const fn new(x1: u32, y1: u32, x2: u32, y2: u32) -> Self {
        Self { x1, y1, x2, y2 }
    }

    pub fn clamp(self, width: u32, height: u32) -> Self {
        let x1 = self.x1.min(width);
        let y1 = self.y1.min(height);
        let x2 = self.x2.min(width).max(x1);
        let y2 = self.y2.min(height).max(y1);
        Self { x1, y1, x2, y2 }
    }
}

#[derive(Debug, Clone, Copy)]
struct MaskedPixel {
    tx: usize,
    ty: usize,
    r: i32,
    g: i32,
    b: i32,
    /// `alpha * alpha` in `1..=65025`, allowing exact integer `u64` accumulation without float divisions.
    w2: u64,
}

#[derive(Debug, Clone)]
pub struct Template {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
    pub mask: Option<Vec<u8>>,
    masked_pixels: Vec<MaskedPixel>,
    tmpl_sq_sum: f64,
    tmpl_sq_sum_u64: u64,
    coarse_w: usize,
    coarse_h: usize,
    coarse_rgb: Vec<u8>,
    coarse_mask: Option<Vec<u8>>,
    coarse_masked_pixels: Vec<MaskedPixel>,
    coarse_sq_sum: f64,
    coarse_sq_sum_u64: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hit {
    pub name: String,
    pub score: f64,
    pub threshold: f64,
    pub top_left: Option<(i32, i32)>,
    pub center: Option<(i32, i32)>,
    pub missing: bool,
}

impl Hit {
    pub fn found(&self) -> bool {
        !self.missing && self.top_left.is_some() && self.score < self.threshold
    }

    pub fn missing(name: impl Into<String>, threshold: f64) -> Self {
        Self {
            name: name.into(),
            score: 1.0,
            threshold,
            top_left: None,
            center: None,
            missing: true,
        }
    }
}

#[derive(Debug, Error)]
pub enum TemplateError {
    #[error("failed to load template {path}: {source}")]
    Load {
        path: String,
        #[source]
        source: image::ImageError,
    },
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

fn downsample_rgb(
    raw: &[u8],
    stride: usize,
    x0: usize,
    y0: usize,
    w: usize,
    h: usize,
    step: usize,
) -> (usize, usize, Vec<u8>) {
    let cw = w / step;
    let ch = h / step;
    let mut out = Vec::with_capacity(cw * ch * 3);
    let area = (step * step) as u32;
    for cy in 0..ch {
        let by = y0 + cy * step;
        for cx in 0..cw {
            let bx = x0 + cx * step;
            let mut sr = 0u32;
            let mut sg = 0u32;
            let mut sb = 0u32;
            for dy in 0..step {
                let row = (by + dy) * stride + bx * 3;
                for dx in 0..step {
                    let off = row + dx * 3;
                    sr += raw[off] as u32;
                    sg += raw[off + 1] as u32;
                    sb += raw[off + 2] as u32;
                }
            }
            out.push((sr / area) as u8);
            out.push((sg / area) as u8);
            out.push((sb / area) as u8);
        }
    }
    (cw, ch, out)
}

impl Template {
    pub fn from_rgb(name: impl Into<String>, width: u32, height: u32, rgb: Vec<u8>) -> Self {
        let tmpl_sq_sum: f64 = rgb.iter().map(|&v| (v as f64) * (v as f64)).sum();
        let (coarse_w, coarse_h, coarse_rgb) = if width >= 24 && height >= 16 {
            downsample_rgb(
                &rgb,
                (width as usize) * 3,
                0,
                0,
                width as usize,
                height as usize,
                PYRAMID_STEP,
            )
        } else {
            (0, 0, Vec::new())
        };
        let coarse_sq_sum: f64 = coarse_rgb.iter().map(|&v| (v as f64) * (v as f64)).sum();
        Self {
            name: name.into(),
            width,
            height,
            rgb,
            mask: None,
            masked_pixels: Vec::new(),
            tmpl_sq_sum,
            tmpl_sq_sum_u64: 0,
            coarse_w,
            coarse_h,
            coarse_rgb,
            coarse_mask: None,
            coarse_masked_pixels: Vec::new(),
            coarse_sq_sum,
            coarse_sq_sum_u64: 0,
        }
    }

    /// Build a sub-template containing only the bottom half of this template (e.g. the golden
    /// V-tip of `next_node.png` when sandstorm/fog overlays obscure the top text).
    pub fn crop_bottom_half(&self) -> Option<Self> {
        if self.width < 8 || self.height < 12 {
            return None;
        }
        let y0 = self.height / 2;
        let nh = self.height - y0;
        let w = self.width as usize;
        let mut rgb = Vec::with_capacity(w * (nh as usize) * 3);
        for y in (y0 as usize)..(self.height as usize) {
            let row = y * w * 3;
            rgb.extend_from_slice(&self.rgb[row..row + w * 3]);
        }
        let name = format!("{}_tip", self.name);
        let Some(ref src_mask) = self.mask else {
            return Some(Self::from_rgb(name, self.width, nh, rgb));
        };
        let mut mask = Vec::with_capacity(w * (nh as usize));
        let mut masked_pixels = Vec::new();
        let mut tmpl_sq_sum = 0.0_f64;
        let mut tmpl_sq_sum_u64 = 0_u64;
        let mut all_opaque = true;
        for ny in 0..(nh as usize) {
            let sy = (y0 as usize) + ny;
            for nx in 0..w {
                let a = src_mask[sy * w + nx];
                mask.push(a);
                if a < 255 {
                    all_opaque = false;
                }
                if a > 0 {
                    let off = (ny * w + nx) * 3;
                    let r = rgb[off];
                    let g = rgb[off + 1];
                    let b = rgb[off + 2];
                    let wf = (a as f64) / 255.0;
                    tmpl_sq_sum += wf * wf * ((r as f64).powi(2) + (g as f64).powi(2) + (b as f64).powi(2));
                    let wu = a as u64;
                    let w2 = wu * wu;
                    masked_pixels.push(MaskedPixel {
                        tx: nx,
                        ty: ny,
                        r: r as i32,
                        g: g as i32,
                        b: b as i32,
                        w2,
                    });
                    let rgb2 = (r as u64) * (r as u64) + (g as u64) * (g as u64) + (b as u64) * (b as u64);
                    tmpl_sq_sum_u64 += w2 * rgb2;
                }
            }
        }
        if masked_pixels.len() < 16 {
            return None;
        }
        if all_opaque {
            return Some(Self::from_rgb(name, self.width, nh, rgb));
        }
        let (coarse_w, coarse_h, coarse_rgb) = if self.width >= 24 && nh >= 16 {
            downsample_rgb(&rgb, w * 3, 0, 0, w, nh as usize, PYRAMID_STEP)
        } else {
            (0, 0, Vec::new())
        };
        let mut coarse_mask_vec = Vec::with_capacity(coarse_w * coarse_h);
        let mut coarse_masked_pixels = Vec::new();
        let mut coarse_sq_sum_u64 = 0_u64;
        for cy in 0..coarse_h {
            for cx in 0..coarse_w {
                let mut cell_opaque = true;
                for dy in 0..PYRAMID_STEP {
                    let row = (cy * PYRAMID_STEP + dy) * w + cx * PYRAMID_STEP;
                    for dx in 0..PYRAMID_STEP {
                        if mask[row + dx] != 255 {
                            cell_opaque = false;
                            break;
                        }
                    }
                    if !cell_opaque {
                        break;
                    }
                }
                if cell_opaque {
                    coarse_mask_vec.push(255u8);
                    let off = (cy * coarse_w + cx) * 3;
                    let r = coarse_rgb[off] as i32;
                    let g = coarse_rgb[off + 1] as i32;
                    let b = coarse_rgb[off + 2] as i32;
                    coarse_masked_pixels.push(MaskedPixel { tx: cx, ty: cy, r, g, b, w2: 1 });
                    coarse_sq_sum_u64 += (r as u64) * (r as u64) + (g as u64) * (g as u64) + (b as u64) * (b as u64);
                } else {
                    coarse_mask_vec.push(0u8);
                }
            }
        }
        let (coarse_mask, coarse_masked_pixels, coarse_sq_sum_u64) = if coarse_masked_pixels.len() >= 16 {
            (Some(coarse_mask_vec), coarse_masked_pixels, coarse_sq_sum_u64)
        } else {
            (None, Vec::new(), 0)
        };
        let coarse_sq_sum: f64 = coarse_rgb.iter().map(|&v| (v as f64) * (v as f64)).sum();
        Some(Self {
            name,
            width: self.width,
            height: nh,
            rgb,
            mask: Some(mask),
            masked_pixels,
            tmpl_sq_sum,
            tmpl_sq_sum_u64,
            coarse_w,
            coarse_h,
            coarse_rgb,
            coarse_mask,
            coarse_masked_pixels,
            coarse_sq_sum,
            coarse_sq_sum_u64,
        })
    }

    pub fn load(path: &Path) -> Result<Self, TemplateError> {
        let dyn_img = image::open(path).map_err(|source| TemplateError::Load {
            path: path.display().to_string(),
            source,
        })?;
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown")
            .to_string();
        let (width, height) = dyn_img.dimensions();
        let has_alpha = dyn_img.color().has_alpha();
        if has_alpha {
            let rgba = dyn_img.to_rgba8();
            let mut rgb = Vec::with_capacity((width * height * 3) as usize);
            let mut mask = Vec::with_capacity((width * height) as usize);
            let mut masked_pixels = Vec::new();
            let mut tmpl_sq_sum = 0.0_f64;
            let mut tmpl_sq_sum_u64 = 0_u64;
            let mut all_opaque = true;
            for (idx, p) in rgba.pixels().enumerate() {
                rgb.push(p[0]);
                rgb.push(p[1]);
                rgb.push(p[2]);
                mask.push(p[3]);
                if p[3] < 255 {
                    all_opaque = false;
                }
                if p[3] > 0 {
                    let w = (p[3] as f64) / 255.0;
                    let w2f = w * w;
                    tmpl_sq_sum += w2f
                        * ((p[0] as f64).powi(2)
                            + (p[1] as f64).powi(2)
                            + (p[2] as f64).powi(2));

                    let w_u = p[3] as u64;
                    let w2 = w_u * w_u;
                    let tx = idx % (width as usize);
                    let ty = idx / (width as usize);
                    masked_pixels.push(MaskedPixel {
                        tx,
                        ty,
                        r: p[0] as i32,
                        g: p[1] as i32,
                        b: p[2] as i32,
                        w2,
                    });
                    let rgb2 = (p[0] as u64) * (p[0] as u64)
                        + (p[1] as u64) * (p[1] as u64)
                        + (p[2] as u64) * (p[2] as u64);
                    tmpl_sq_sum_u64 += w2 * rgb2;
                }
            }
            if all_opaque {
                return Ok(Self::from_rgb(name, width, height, rgb));
            }
            let (coarse_w, coarse_h, coarse_rgb) = if width >= 24 && height >= 16 {
                downsample_rgb(
                    &rgb,
                    (width as usize) * 3,
                    0,
                    0,
                    width as usize,
                    height as usize,
                    PYRAMID_STEP,
                )
            } else {
                (0, 0, Vec::new())
            };

            // Only keep 4×4 coarse cells that are 100% opaque so background bleed never corrupts coarse scores.
            let mut coarse_mask_vec = Vec::with_capacity(coarse_w * coarse_h);
            let mut coarse_masked_pixels = Vec::new();
            let mut coarse_sq_sum_u64 = 0_u64;
            for cy in 0..coarse_h {
                for cx in 0..coarse_w {
                    let mut cell_opaque = true;
                    for dy in 0..PYRAMID_STEP {
                        let row = (cy * PYRAMID_STEP + dy) * (width as usize) + cx * PYRAMID_STEP;
                        for dx in 0..PYRAMID_STEP {
                            if mask[row + dx] != 255 {
                                cell_opaque = false;
                                break;
                            }
                        }
                        if !cell_opaque {
                            break;
                        }
                    }
                    if cell_opaque {
                        coarse_mask_vec.push(255u8);
                        let off = (cy * coarse_w + cx) * 3;
                        let r = coarse_rgb[off] as i32;
                        let g = coarse_rgb[off + 1] as i32;
                        let b = coarse_rgb[off + 2] as i32;
                        coarse_masked_pixels.push(MaskedPixel {
                            tx: cx,
                            ty: cy,
                            r,
                            g,
                            b,
                            w2: 1,
                        });
                        coarse_sq_sum_u64 += (r as u64) * (r as u64)
                            + (g as u64) * (g as u64)
                            + (b as u64) * (b as u64);
                    } else {
                        coarse_mask_vec.push(0u8);
                    }
                }
            }
            let (coarse_mask, coarse_masked_pixels, coarse_sq_sum_u64) =
                if coarse_masked_pixels.len() >= 16 {
                    (Some(coarse_mask_vec), coarse_masked_pixels, coarse_sq_sum_u64)
                } else {
                    (None, Vec::new(), 0)
                };
            let coarse_sq_sum: f64 = coarse_rgb.iter().map(|&v| (v as f64) * (v as f64)).sum();
            Ok(Self {
                name,
                width,
                height,
                rgb,
                mask: Some(mask),
                masked_pixels,
                tmpl_sq_sum,
                tmpl_sq_sum_u64,
                coarse_w,
                coarse_h,
                coarse_rgb,
                coarse_mask,
                coarse_masked_pixels,
                coarse_sq_sum,
                coarse_sq_sum_u64,
            })
        } else {
            let img = dyn_img.to_rgb8();
            Ok(Self::from_rgb(name, width, height, img.into_raw()))
        }
    }
}

pub fn load_templates(dir: &Path) -> HashMap<String, Template> {
    let mut bank = HashMap::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return bank;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("png") {
            continue;
        }
        if let Ok(tmpl) = Template::load(&path) {
            bank.insert(tmpl.name.clone(), tmpl);
        }
    }
    bank
}

/// Fast normalized squared difference (`TM_SQDIFF_NORMED`) using a 4× coarse-to-fine pyramid.
pub fn match_template(frame: &RgbImage, tmpl: &Template, rect: Rect, threshold: f64) -> Hit {
    let (fw, fh) = frame.dimensions();
    let roi = rect.clamp(fw, fh);
    let rw = roi.x2 - roi.x1;
    let rh = roi.y2 - roi.y1;
    if rw < tmpl.width || rh < tmpl.height || tmpl.width == 0 || tmpl.height == 0 {
        return Hit {
            name: tmpl.name.clone(),
            score: 1.0,
            threshold,
            top_left: None,
            center: None,
            missing: false,
        };
    }

    let raw = frame.as_raw();
    let stride = (fw * 3) as usize;
    let tw = tmpl.width as usize;
    let th = tmpl.height as usize;
    let max_ox = (rw - tmpl.width) as usize;
    let max_oy = (rh - tmpl.height) as usize;

    // Use 4× coarse-to-fine pyramid whenever the search space is large (> 256 positions)
    // and the template has a valid coarse representation (either unmasked, or >=16 fully-opaque 4×4 cells).
    let use_pyramid = (tmpl.mask.is_none() || tmpl.coarse_mask.is_some())
        && tmpl.coarse_w >= 4
        && tmpl.coarse_h >= 3
        && (max_ox + 1) * (max_oy + 1) > 256;

    let (best_score, best_pos) = if use_pyramid {
        match_coarse_to_fine(raw, stride, roi, tmpl, max_ox, max_oy)
    } else {
        match_direct(raw, stride, roi, tmpl, 0..=max_ox, 0..=max_oy, tw, th)
    };

    let center = (
        best_pos.0 + (tmpl.width as i32 / 2),
        best_pos.1 + (tmpl.height as i32 / 2),
    );
    Hit {
        name: tmpl.name.clone(),
        score: if best_score.is_finite() { best_score } else { 1.0 },
        threshold,
        top_left: Some(best_pos),
        center: Some(center),
        missing: false,
    }
}

fn match_coarse_to_fine(
    raw: &[u8],
    stride: usize,
    roi: Rect,
    tmpl: &Template,
    max_ox: usize,
    max_oy: usize,
) -> (f64, (i32, i32)) {
    let rw = (roi.x2 - roi.x1) as usize;
    let rh = (roi.y2 - roi.y1) as usize;
    let (crw, crh, coarse_roi) = downsample_rgb(
        raw,
        stride,
        roi.x1 as usize,
        roi.y1 as usize,
        rw,
        rh,
        PYRAMID_STEP,
    );
    if crw < tmpl.coarse_w || crh < tmpl.coarse_h {
        return match_direct(
            raw,
            stride,
            roi,
            tmpl,
            0..=max_ox,
            0..=max_oy,
            tmpl.width as usize,
            tmpl.height as usize,
        );
    }

    let c_stride = crw * 3;
    let c_max_ox = crw - tmpl.coarse_w;
    let c_max_oy = crh - tmpl.coarse_h;
    let is_masked = tmpl.coarse_mask.is_some();
    let top_k = if is_masked {
        COARSE_TOP_K_MASKED
    } else {
        COARSE_TOP_K
    };
    let mut top: Vec<(f64, usize, usize)> = Vec::with_capacity(top_k + 1);

    for coy in 0..=c_max_oy {
        for cox in 0..=c_max_ox {
            let score = if is_masked {
                let (diff_sq, img_sq) = sqdiff_masked_pixels_u64(
                    &coarse_roi,
                    c_stride,
                    cox,
                    coy,
                    &tmpl.coarse_masked_pixels,
                );
                norm_sqdiff(diff_sq as f64, img_sq as f64, tmpl.coarse_sq_sum_u64 as f64)
            } else {
                let (diff_sq, img_sq) = sqdiff_unmasked_u64(
                    &coarse_roi,
                    c_stride,
                    cox,
                    coy,
                    &tmpl.coarse_rgb,
                    tmpl.coarse_w,
                    tmpl.coarse_h,
                );
                norm_sqdiff(diff_sq as f64, img_sq as f64, tmpl.coarse_sq_sum)
            };
            if top.len() < top_k || score < top[top.len() - 1].0 {
                // Keep spatially diverse peaks (at least 2 coarse cells apart).
                if let Some(existing) = top
                    .iter_mut()
                    .find(|&&mut (_, ex, ey)| ex.abs_diff(cox) <= 1 && ey.abs_diff(coy) <= 1)
                {
                    if score < existing.0 {
                        *existing = (score, cox, coy);
                    }
                } else {
                    top.push((score, cox, coy));
                }
                top.sort_by(|a, b| a.0.total_cmp(&b.0));
                if top.len() > top_k {
                    top.truncate(top_k);
                }
            }
        }
    }

    let tw = tmpl.width as usize;
    let th = tmpl.height as usize;
    let mut best_score = f64::INFINITY;
    let mut best_pos = (roi.x1 as i32, roi.y1 as i32);

    for &(_, cox, coy) in &top {
        let cx = cox * PYRAMID_STEP;
        let cy = coy * PYRAMID_STEP;
        let x_lo = cx.saturating_sub(PYRAMID_STEP);
        let x_hi = (cx + PYRAMID_STEP).min(max_ox);
        let y_lo = cy.saturating_sub(PYRAMID_STEP);
        let y_hi = (cy + PYRAMID_STEP).min(max_oy);
        let (s, pos) = match_direct(raw, stride, roi, tmpl, x_lo..=x_hi, y_lo..=y_hi, tw, th);
        if s < best_score {
            best_score = s;
            best_pos = pos;
            if best_score < 1e-6 {
                break;
            }
        }
    }

    (best_score, best_pos)
}

fn match_direct(
    raw: &[u8],
    stride: usize,
    roi: Rect,
    tmpl: &Template,
    ox_range: std::ops::RangeInclusive<usize>,
    oy_range: std::ops::RangeInclusive<usize>,
    tw: usize,
    th: usize,
) -> (f64, (i32, i32)) {
    let mut best_score = f64::INFINITY;
    let mut best_pos = (roi.x1 as i32, roi.y1 as i32);

    for oy in oy_range {
        let fy0 = roi.y1 as usize + oy;
        for ox in ox_range.clone() {
            let fx0 = roi.x1 as usize + ox;
            let score = if tmpl.mask.is_none() {
                let (diff_sq, img_sq) =
                    sqdiff_unmasked_u64(raw, stride, fx0, fy0, &tmpl.rgb, tw, th);
                norm_sqdiff(diff_sq as f64, img_sq as f64, tmpl.tmpl_sq_sum)
            } else {
                let (diff_sq, img_sq) =
                    sqdiff_masked_pixels_u64(raw, stride, fx0, fy0, &tmpl.masked_pixels);
                norm_sqdiff(diff_sq as f64, img_sq as f64, tmpl.tmpl_sq_sum_u64 as f64)
            };
            if score < best_score {
                best_score = score;
                best_pos = ((roi.x1 as usize + ox) as i32, (roi.y1 as usize + oy) as i32);
                if best_score < 1e-7 {
                    return (best_score, best_pos);
                }
            }
        }
    }
    (best_score, best_pos)
}

#[inline]
fn norm_sqdiff(diff_sq: f64, img_sq: f64, tmpl_sq: f64) -> f64 {
    let denom = (img_sq * tmpl_sq).sqrt();
    if denom > 1e-12 {
        (diff_sq / denom).clamp(0.0, 1.0)
    } else if diff_sq <= 1e-12 {
        0.0
    } else {
        1.0
    }
}

#[inline]
fn sqdiff_unmasked_u64(
    raw: &[u8],
    stride: usize,
    fx0: usize,
    fy0: usize,
    tmpl: &[u8],
    tw: usize,
    th: usize,
) -> (u64, u64) {
    let mut diff_sq = 0u64;
    let mut img_sq = 0u64;
    let row_bytes = tw * 3;
    for ty in 0..th {
        let f_start = (fy0 + ty) * stride + fx0 * 3;
        let f_row = &raw[f_start..f_start + row_bytes];
        let t_row = &tmpl[ty * row_bytes..(ty + 1) * row_bytes];
        for i in 0..row_bytes {
            let iv = f_row[i] as i32;
            let tv = t_row[i] as i32;
            let d = iv - tv;
            diff_sq += (d * d) as u64;
            img_sq += (iv * iv) as u64;
        }
    }
    (diff_sq, img_sq)
}

#[inline]
fn sqdiff_masked_pixels_u64(
    raw: &[u8],
    stride: usize,
    fx0: usize,
    fy0: usize,
    pixels: &[MaskedPixel],
) -> (u64, u64) {
    let mut diff_sq = 0u64;
    let mut img_sq = 0u64;
    for &p in pixels {
        let fi = (fy0 + p.ty) * stride + (fx0 + p.tx) * 3;
        let ir = raw[fi] as i32;
        let ig = raw[fi + 1] as i32;
        let ib = raw[fi + 2] as i32;
        let dr = ir - p.r;
        let dg = ig - p.g;
        let db = ib - p.b;
        let d2 = (dr * dr + dg * dg + db * db) as u64;
        let i2 = (ir * ir + ig * ig + ib * ib) as u64;
        diff_sq += p.w2 * d2;
        img_sq += p.w2 * i2;
    }
    (diff_sq, img_sq)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    #[test]
    fn finds_painted_blob_with_pyramid() {
        let mut frame = RgbImage::from_pixel(400, 300, Rgb([15, 20, 25]));
        let mut blob = Vec::with_capacity(64 * 32 * 3);
        for y in 0..32u32 {
            for x in 0..64u32 {
                let p = [(50 + x * 3) as u8, (40 + y * 5) as u8, 210u8];
                blob.extend_from_slice(&p);
                frame.put_pixel(137 + x, 93 + y, Rgb(p));
            }
        }
        let tmpl = Template::from_rgb("blob", 64, 32, blob);
        let hit = match_template(&frame, &tmpl, Rect::new(0, 0, 400, 300), DEFAULT_THRESHOLD);
        assert!(hit.found());
        assert!(hit.score < 1e-6);
        assert_eq!(hit.top_left, Some((137, 93)));
        assert_eq!(hit.center, Some((169, 109)));
    }
}
