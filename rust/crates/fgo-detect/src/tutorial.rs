//! Pure-pixel detector for FGO's dark-masked new-player tutorial spotlights.
//!
//! All FGO tutorial spotlights (StoryMap nodes, battle skills, attack/command prompts,
//! NP/target prompts) dim ~80%+ of the screen and draw a glowing cyan double-chevron
//! (`>>` / `vv` / `<<` / `^^`) pointing directly at the un-dimmed target control.

use image::RgbImage;

use crate::Rect;

const GRID_W: usize = 320;
const GRID_H: usize = 180;
const LOGICAL_W: f32 = 1280.0;
const LOGICAL_H: f32 = 720.0;
const CELL_PX: usize = 4;

/// Empirical dim-mask thresholds measured on `lum < 60` (benchmarked against all
/// `artifacts/raw/` frames):
/// - Real tutorials (map, battle skill, command cards, Da Vinci enhance menu):
///   `d60 ∈ [0.863, 0.929]`, `p50_lum ∈ [5.9, 30.5]`.
/// - Darkest non-tutorial fixture (`chaldea_gate/11_fuyuki_map_return_btn.png`):
///   `d60 = 0.767`, `p50_lum = 23.5`.
/// When a standalone OCR `点击` label anchors the chevron, allow brighter semi-transparent
/// menu overlays (`d60 >= 0.60`, `p50_lum <= 60.0`) since `点击` + chevron is already unique.
const MIN_DARK60_NO_LABEL: f32 = 0.82;
const MAX_P50_NO_LABEL: f32 = 40.0;
const MIN_DARK60_WITH_LABEL: f32 = 0.60;
const MAX_P50_WITH_LABEL: f32 = 60.0;

const MIN_CHEVRON_CELLS: usize = 120;
const MAX_CHEVRON_CELLS: usize = 900;
const MIN_CHEVRON_DIM: u32 = 48;
const MAX_CHEVRON_DIM: u32 = 180;
const MAX_CHEVRON_ASPECT: f32 = 2.2;
const MAX_LABEL_DIST: f32 = 260.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArrowDir {
    Right,
    Down,
    Left,
    Up,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TutorialSpotlight {
    pub chevron_bbox: Rect,
    pub dir: ArrowDir,
    pub tap: (i32, i32),
    pub dark_frac: f32,
    pub p50_lum: f32,
}

#[inline]
fn luma(rgb: [u8; 3]) -> f32 {
    0.299 * f32::from(rgb[0]) + 0.587 * f32::from(rgb[1]) + 0.114 * f32::from(rgb[2])
}

#[inline]
fn is_cyan_chevron(rgb: [u8; 3]) -> bool {
    let (r, g, b) = (i32::from(rgb[0]), i32::from(rgb[1]), i32::from(rgb[2]));
    b > 170 && g > 130 && r < 110 && (b - r) > 100
}

#[inline]
fn sample_rgb(frame: &RgbImage, lx: u32, ly: u32) -> [u8; 3] {
    let fw = frame.width();
    let fh = frame.height();
    let px = ((u64::from(lx) * u64::from(fw)) / 1280).min(u64::from(fw - 1)) as u32;
    let py = ((u64::from(ly) * u64::from(fh)) / 720).min(u64::from(fh - 1)) as u32;
    frame.get_pixel(px, py).0
}

/// Measure screen-wide darkness on the `320×180` logical grid: `(dark_frac_lt_60, p50_lum)`.
pub fn measure_dark_mask(frame: &RgbImage) -> (f32, f32) {
    if frame.width() < 320 || frame.height() < 180 {
        return (0.0, 255.0);
    }
    let mut hist = [0u32; 256];
    let mut dark = 0u32;
    let total = (GRID_W * GRID_H) as u32;
    for gy in 0..GRID_H {
        let ly = (gy * CELL_PX + 2) as u32;
        for gx in 0..GRID_W {
            let lx = (gx * CELL_PX + 2) as u32;
            let lum = luma(sample_rgb(frame, lx, ly));
            if lum < 60.0 {
                dark += 1;
            }
            let bin = lum.round().clamp(0.0, 255.0) as usize;
            hist[bin] += 1;
        }
    }
    let half = total / 2;
    let mut acc = 0u32;
    let mut p50 = 255.0;
    for (bin, &count) in hist.iter().enumerate() {
        acc += count;
        if acc >= half {
            p50 = bin as f32;
            break;
        }
    }
    (dark as f32 / total as f32, p50)
}

#[derive(Debug, Clone)]
struct ChevronComp {
    cells: usize,
    bbox: Rect,
    // Cell coordinates relative to `GRID_W × GRID_H` for tip-narrowing orientation fallback.
    pts: Vec<(usize, usize)>,
}

fn find_cyan_chevrons(frame: &RgbImage) -> Vec<ChevronComp> {
    let mut grid = vec![false; GRID_W * GRID_H];
    // Full logical 1280×720 scan (only invoked after `measure_dark_mask` passes) so thin 1-2px
    // glowing cyan chevron outlines never fracture into disconnected sub-components.
    for ly in 0..720u32 {
        let gy = (ly as usize) / CELL_PX;
        for lx in 0..1280u32 {
            if is_cyan_chevron(sample_rgb(frame, lx, ly)) {
                let gx = (lx as usize) / CELL_PX;
                grid[gy * GRID_W + gx] = true;
            }
        }
    }

    let mut vis = vec![false; GRID_W * GRID_H];
    let mut comps = Vec::new();
    let mut stack = Vec::new();

    for sy in 0..GRID_H {
        for sx in 0..GRID_W {
            let start = sy * GRID_W + sx;
            if !grid[start] || vis[start] {
                continue;
            }
            vis[start] = true;
            stack.push((sx, sy));
            let mut pts = Vec::new();
            let (mut x0, mut x1, mut y0, mut y1) = (sx, sx, sy, sy);
            while let Some((cx, cy)) = stack.pop() {
                pts.push((cx, cy));
                x0 = x0.min(cx);
                x1 = x1.max(cx);
                y0 = y0.min(cy);
                y1 = y1.max(cy);
                for (nx, ny) in [
                    (cx.wrapping_sub(1), cy),
                    (cx + 1, cy),
                    (cx, cy.wrapping_sub(1)),
                    (cx, cy + 1),
                ] {
                    if nx < GRID_W && ny < GRID_H {
                        let idx = ny * GRID_W + nx;
                        if grid[idx] && !vis[idx] {
                            vis[idx] = true;
                            stack.push((nx, ny));
                        }
                    }
                }
            }
            let cells = pts.len();
            let bx1 = (x0 * CELL_PX) as u32;
            let by1 = (y0 * CELL_PX) as u32;
            let bx2 = ((x1 + 1) * CELL_PX) as u32;
            let by2 = ((y1 + 1) * CELL_PX) as u32;
            let w = bx2 - bx1;
            let h = by2 - by1;
            let aspect = (w.max(h) as f32) / (w.min(h).max(1) as f32);
            if (MIN_CHEVRON_CELLS..=MAX_CHEVRON_CELLS).contains(&cells)
                && (MIN_CHEVRON_DIM..=MAX_CHEVRON_DIM).contains(&w)
                && (MIN_CHEVRON_DIM..=MAX_CHEVRON_DIM).contains(&h)
                && aspect <= MAX_CHEVRON_ASPECT
            {
                comps.push(ChevronComp {
                    cells,
                    bbox: Rect {
                        x1: bx1,
                        y1: by1,
                        x2: bx2,
                        y2: by2,
                    },
                    pts,
                });
            }
        }
    }
    comps
}

fn infer_direction(comp: &ChevronComp, label_center: Option<(f32, f32)>) -> ArrowDir {
    let cx = 0.5 * (comp.bbox.x1 + comp.bbox.x2) as f32;
    let cy = 0.5 * (comp.bbox.y1 + comp.bbox.y2) as f32;

    if let Some((lx, ly)) = label_center {
        let dx = cx - lx;
        let dy = cy - ly;
        if dx * dx + dy * dy >= 30.0 * 30.0 {
            return if dx.abs() >= dy.abs() {
                if dx >= 0.0 {
                    ArrowDir::Right
                } else {
                    ArrowDir::Left
                }
            } else if dy >= 0.0 {
                ArrowDir::Down
            } else {
                ArrowDir::Up
            };
        }
    }

    // Fallback without a `点击` label: compare the perpendicular span of the two outer 25%
    // bands. Double-chevrons have wide wings at the tail and narrow to a point at the tip.
    let w = (comp.bbox.x2 - comp.bbox.x1) as f32;
    let h = (comp.bbox.y2 - comp.bbox.y1) as f32;
    if h >= w {
        // Horizontal arrow (`Right` or `Left`).
        let gx0 = (comp.bbox.x1 as usize) / CELL_PX;
        let gx1 = (comp.bbox.x2 as usize) / CELL_PX;
        let band = ((gx1 - gx0) / 4).max(1);
        let span = |lo: usize, hi: usize| -> usize {
            let mut min_y = usize::MAX;
            let mut max_y = 0usize;
            for &(px, py) in &comp.pts {
                if px >= lo && px < hi {
                    min_y = min_y.min(py);
                    max_y = max_y.max(py);
                }
            }
            max_y.saturating_sub(min_y)
        };
        let left_span = span(gx0, gx0 + band);
        let right_span = span(gx1.saturating_sub(band), gx1);
        if left_span >= right_span {
            ArrowDir::Right
        } else {
            ArrowDir::Left
        }
    } else {
        // Vertical arrow (`Down` or `Up`).
        let gy0 = (comp.bbox.y1 as usize) / CELL_PX;
        let gy1 = (comp.bbox.y2 as usize) / CELL_PX;
        let band = ((gy1 - gy0) / 4).max(1);
        let span = |lo: usize, hi: usize| -> usize {
            let mut min_x = usize::MAX;
            let mut max_x = 0usize;
            for &(px, py) in &comp.pts {
                if py >= lo && py < hi {
                    min_x = min_x.min(px);
                    max_x = max_x.max(px);
                }
            }
            max_x.saturating_sub(min_x)
        };
        let top_span = span(gy0, gy0 + band);
        let bot_span = span(gy1.saturating_sub(band), gy1);
        if top_span >= bot_span {
            ArrowDir::Down
        } else {
            ArrowDir::Up
        }
    }
}

/// Locate the center of the first bright un-dimmed cutout ahead of the chevron tip.
fn locate_target_tap(frame: &RgbImage, bbox: Rect, dir: ArrowDir) -> (i32, i32) {
    let cx = ((bbox.x1 + bbox.x2) / 2) as i32;
    let cy = ((bbox.y1 + bbox.y2) / 2) as i32;
    let perp_half = 36i32;
    let step = 8i32;
    let max_dist = 152i32;

    let slice_bright_frac = |d: i32| -> f32 {
        let mut bright = 0u32;
        let mut count = 0u32;
        for dd in d..(d + step) {
            for p in -perp_half..=perp_half {
                if p % 2 != 0 || dd % 2 != 0 {
                    continue;
                }
                let (x, y) = match dir {
                    ArrowDir::Right => (bbox.x2 as i32 + dd, cy + p),
                    ArrowDir::Left => (bbox.x1 as i32 - dd, cy + p),
                    ArrowDir::Down => (cx + p, bbox.y2 as i32 + dd),
                    ArrowDir::Up => (cx + p, bbox.y1 as i32 - dd),
                };
                if !(0..1280).contains(&x) || !(0..720).contains(&y) {
                    continue;
                }
                let rgb = sample_rgb(frame, x as u32, y as u32);
                if is_cyan_chevron(rgb) {
                    continue;
                }
                count += 1;
                if luma(rgb) > 55.0 {
                    bright += 1;
                }
            }
        }
        if count == 0 {
            0.0
        } else {
            bright as f32 / count as f32
        }
    };

    let mut start_d: Option<i32> = None;
    let mut end_d: i32 = max_dist;
    let mut dim_run = 0u32;
    let scan_limit = 240i32;
    let mut d = 0i32;
    while d < scan_limit {
        let frac = slice_bright_frac(d);
        if start_d.is_none() {
            if frac >= 0.45 {
                start_d = Some(d);
            }
        } else if frac < 0.25 {
            dim_run += 1;
            // Require two consecutive dim slices (16px) so thin internal borders (e.g. the
            // portrait-to-banner line on a command card) do not prematurely truncate the span.
            if dim_run >= 2 {
                end_d = d - step;
                break;
            }
        } else {
            dim_run = 0;
        }
        d += step;
    }
    if start_d.is_some() && dim_run == 0 && d >= scan_limit {
        end_d = scan_limit;
    }

    let offset = if let Some(sd) = start_d {
        let depth = (end_d.min(scan_limit) - sd).max(step);
        if depth >= 140 {
            // Tall/wide lit target (e.g. a 200px command card whose top edge carries `20%` crit
            // text): aim deeper into the control body instead of stopping at the upper label.
            sd + (depth / 2).min(96)
        } else {
            // Compact icon/node (e.g. 60px skill icon next to HP bar): compute brightness-weighted
            // centroid over at most a 48px window from `sd`.
            let mut w_sum = 0.0f32;
            let mut wd_sum = 0.0f32;
            let mut cur = sd;
            let limit = (sd + 48).min(max_dist);
            while cur < limit {
                let frac = slice_bright_frac(cur);
                if frac < 0.25 {
                    break;
                }
                let center_d = cur as f32 + step as f32 * 0.5;
                w_sum += frac;
                wd_sum += frac * center_d;
                cur += step;
            }
            if w_sum > 0.0 {
                (wd_sum / w_sum).round() as i32
            } else {
                sd + 24
            }
        }
    } else {
        40
    };

    let (tx, ty) = match dir {
        ArrowDir::Right => (bbox.x2 as i32 + offset, cy),
        ArrowDir::Left => (bbox.x1 as i32 - offset, cy),
        ArrowDir::Down => (cx, bbox.y2 as i32 + offset),
        ArrowDir::Up => (cx, bbox.y1 as i32 - offset),
    };
    (
        tx.clamp(20, LOGICAL_W as i32 - 20),
        ty.clamp(20, LOGICAL_H as i32 - 20),
    )
}

/// Detect all dark-masked tutorial spotlight targets (e.g. 1 target for map/skill/speed
/// tutorials, or 3 side-by-side targets for command-card selection tutorials).
///
/// When `label_centers` is non-empty (from OCR `点击` boxes), pairs each label with its
/// closest valid chevron within `260px` (filtering out distant cyan UI elements such as
/// Arts card borders), deduplicates targets within `60px`, and sorts left-to-right.
pub fn detect_tutorial_spotlights(
    frame: &RgbImage,
    label_centers: &[(f32, f32)],
) -> Vec<TutorialSpotlight> {
    let (dark_frac, p50_lum) = measure_dark_mask(frame);
    let (min_dark, max_p50) = if label_centers.is_empty() {
        (MIN_DARK60_NO_LABEL, MAX_P50_NO_LABEL)
    } else {
        (MIN_DARK60_WITH_LABEL, MAX_P50_WITH_LABEL)
    };
    if dark_frac < min_dark || p50_lum > max_p50 {
        return Vec::new();
    }

    let comps = find_cyan_chevrons(frame);
    if comps.is_empty() {
        return Vec::new();
    }

    let mut out: Vec<TutorialSpotlight> = Vec::new();
    if !label_centers.is_empty() {
        for &(lx, ly) in label_centers {
            let Some(best) = comps
                .iter()
                .filter_map(|c| {
                    let cx = 0.5 * (c.bbox.x1 + c.bbox.x2) as f32;
                    let cy = 0.5 * (c.bbox.y1 + c.bbox.y2) as f32;
                    let dist = ((cx - lx).powi(2) + (cy - ly).powi(2)).sqrt();
                    (dist <= MAX_LABEL_DIST).then_some((dist, c))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .map(|(_, c)| c)
            else {
                continue;
            };
            let dir = infer_direction(best, Some((lx, ly)));
            let tap = locate_target_tap(frame, best.bbox, dir);
            if out
                .iter()
                .any(|o| (o.tap.0 - tap.0).abs() < 60 && (o.tap.1 - tap.1).abs() < 60)
            {
                continue;
            }
            out.push(TutorialSpotlight {
                chevron_bbox: best.bbox,
                dir,
                tap,
                dark_frac,
                p50_lum,
            });
        }
        out.sort_by_key(|s| (s.tap.0, s.tap.1));
    } else if let Some(best) = comps.iter().max_by_key(|c| c.cells) {
        let dir = infer_direction(best, None);
        let tap = locate_target_tap(frame, best.bbox, dir);
        out.push(TutorialSpotlight {
            chevron_bbox: best.bbox,
            dir,
            tap,
            dark_frac,
            p50_lum,
        });
    }
    out
}

/// Convenience single-target wrapper around [`detect_tutorial_spotlights`].
pub fn detect_tutorial_spotlight(
    frame: &RgbImage,
    label_center: Option<(f32, f32)>,
) -> Option<TutorialSpotlight> {
    let labels = label_center.into_iter().collect::<Vec<_>>();
    detect_tutorial_spotlights(frame, &labels).into_iter().next()
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;
    use std::path::{Path, PathBuf};

    fn collect_pngs(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                collect_pngs(&p, out);
            } else if p.extension().and_then(|e| e.to_str()) == Some("png") {
                out.push(p);
            }
        }
    }

    fn draw_chevron_spotlight(dir: ArrowDir) -> RgbImage {
        let mut img = RgbImage::from_pixel(1280, 720, Rgb([5, 6, 8]));
        let (cx, cy) = (640i32, 360i32);
        let cyan = Rgb([40, 210, 250]);
        let target_rgb = Rgb([210, 200, 180]);

        // Paint double chevron with wide tail and sharp tip pointing toward `dir`.
        for offset in [-12i32, 12i32] {
            for t in -44i32..=44 {
                let depth = 24 - (t.abs() * 24) / 44;
                let (x, y) = match dir {
                    ArrowDir::Right => (cx + offset + depth, cy + t),
                    ArrowDir::Left => (cx - offset - depth, cy + t),
                    ArrowDir::Down => (cx + t, cy + offset + depth),
                    ArrowDir::Up => (cx + t, cy - offset - depth),
                };
                for dy in -6..=6 {
                    for dx in -6..=6 {
                        img.put_pixel((x + dx) as u32, (y + dy) as u32, cyan);
                    }
                }
            }
        }
        // Paint bright un-dimmed target box ahead of the chevron tip.
        let (tx0, tx1, ty0, ty1) = match dir {
            ArrowDir::Right => (cx + 80, cx + 140, cy - 30, cy + 30),
            ArrowDir::Left => (cx - 140, cx - 80, cy - 30, cy + 30),
            ArrowDir::Down => (cx - 30, cx + 30, cy + 80, cy + 140),
            ArrowDir::Up => (cx - 30, cx + 30, cy - 140, cy - 80),
        };
        for y in ty0..=ty1 {
            for x in tx0..=tx1 {
                img.put_pixel(x as u32, y as u32, target_rgb);
            }
        }
        img
    }

    #[test]
    fn real_map_and_battle_skill_spotlights_resolve_direction_and_target() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");

        let map_img = image::open(root.join("artifacts/raw/22_tutorial_spotlight_map.png"))
            .expect("open 22_tutorial_spotlight_map.png")
            .to_rgb8();
        let map_hit = detect_tutorial_spotlight(&map_img, Some((378.0, 386.0)))
            .expect("expected map spotlight");
        assert_eq!(map_hit.dir, ArrowDir::Right);
        assert!(
            (560..=720).contains(&map_hit.tap.0) && (320..=450).contains(&map_hit.tap.1),
            "map tap missed node: {map_hit:?}"
        );
        // Orientation fallback without OCR `点击` label must also resolve Right.
        let map_nolabel =
            detect_tutorial_spotlight(&map_img, None).expect("expected map spotlight without label");
        assert_eq!(map_nolabel.dir, ArrowDir::Right);

        let skill_img =
            image::open(root.join("artifacts/raw/23_tutorial_spotlight_battle_skill.png"))
                .expect("open 23_tutorial_spotlight_battle_skill.png")
                .to_rgb8();
        let skill_hit = detect_tutorial_spotlight(&skill_img, Some((165.0, 427.0)))
            .expect("expected battle skill spotlight");
        assert_eq!(skill_hit.dir, ArrowDir::Down);
        assert!(
            (133..=193).contains(&skill_hit.tap.0) && (543..=603).contains(&skill_hit.tap.1),
            "skill tap missed Mash S2: {skill_hit:?}"
        );
        let skill_nolabel = detect_tutorial_spotlight(&skill_img, None)
            .expect("expected battle skill spotlight without label");
        assert_eq!(skill_nolabel.dir, ArrowDir::Down);

        // Real 3-chevron command-card spotlight: must return 3 distinct Down targets inside the
        // red/blue card bodies (`y ∈ 450..560`), NOT on the upper `20%` crit label (`y ≈ 397`).
        let cards_img =
            image::open(root.join("artifacts/raw/24_tutorial_spotlight_command_cards.png"))
                .expect("open 24_tutorial_spotlight_command_cards.png")
                .to_rgb8();
        let card_labels = [(140.0, 234.0), (390.0, 234.0), (640.0, 234.0)];
        let card_hits = detect_tutorial_spotlights(&cards_img, &card_labels);
        assert_eq!(card_hits.len(), 3, "expected 3 card targets: {card_hits:?}");
        for (hit, x_range) in card_hits.iter().zip([100..=185, 345..=435, 595..=685]) {
            assert_eq!(hit.dir, ArrowDir::Down);
            assert!(
                x_range.contains(&hit.tap.0) && (450..=560).contains(&hit.tap.1),
                "card tap missed card body: {hit:?}"
            );
        }

        // Real semi-transparent Da Vinci enhance tutorial (`d30=0.492`, `d60=0.863`, `p50=30.5`):
        // must resolve Right directly onto `从者强化` both with and without OCR `点击` label.
        let enh_img = image::open(root.join("artifacts/raw/25_tutorial_spotlight_enhance.png"))
            .expect("open 25_tutorial_spotlight_enhance.png")
            .to_rgb8();
        for lbl in [Some((518.0, 172.0)), None] {
            let enh_hit =
                detect_tutorial_spotlight(&enh_img, lbl).expect("expected enhance spotlight");
            assert_eq!(enh_hit.dir, ArrowDir::Right);
            assert!(
                (720..=1150).contains(&enh_hit.tap.0) && (130..=215).contains(&enh_hit.tap.1),
                "enhance tap missed 从者强化 button: {enh_hit:?}"
            );
        }
    }

    #[test]
    fn synthetic_four_directions_work_without_ocr_label() {
        for (dir, check) in [
            (ArrowDir::Right, (720..=780, 330..=390)),
            (ArrowDir::Left, (500..=560, 330..=390)),
            (ArrowDir::Down, (610..=670, 440..=500)),
            (ArrowDir::Up, (610..=670, 220..=280)),
        ] {
            let img = draw_chevron_spotlight(dir);
            let hit = detect_tutorial_spotlight(&img, None)
                .unwrap_or_else(|| panic!("missed synthetic {dir:?}"));
            assert_eq!(hit.dir, dir);
            assert!(
                check.0.contains(&hit.tap.0) && check.1.contains(&hit.tap.1),
                "synthetic {dir:?} tap out of target: {hit:?}"
            );
        }
    }

    #[test]
    fn zero_false_positives_across_non_tutorial_raw_fixtures() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let mut pngs = Vec::new();
        collect_pngs(&root.join("artifacts/raw"), &mut pngs);
        pngs.sort();
        let mut checked = 0usize;
        for path in pngs {
            let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if name.starts_with("22_tutorial_spotlight_")
                || name.starts_with("23_tutorial_spotlight_")
                || name.starts_with("24_tutorial_spotlight_")
                || name.starts_with("25_tutorial_spotlight_")
            {
                continue;
            }
            let img = image::open(&path)
                .unwrap_or_else(|e| panic!("open {}: {e}", path.display()))
                .to_rgb8();
            assert_eq!(
                detect_tutorial_spotlight(&img, None),
                None,
                "false positive on {}",
                path.display()
            );
            checked += 1;
        }
        assert!(checked >= 20, "expected raw fixtures to be checked, got {checked}");
    }
}
