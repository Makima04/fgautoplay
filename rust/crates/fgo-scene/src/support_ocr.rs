//! Native macOS Vision-backed `SupportOcr` implementation.

use image::RgbImage;

use crate::pixel_digits::{
    SUPPORT_SKILL_SLOT_XS, SupportCardFrame, detect_support_card_frames,
    pixel_skill_level_in_card, pixel_skill_level_roi, slot_has_dark_outline,
};
use crate::support::{SupportOcr, SupportRow};
use crate::vision_ocr::{OcrBox, ocr_roi_logical, parse_level, parse_np_level, parse_skill_slot};

/// Native macOS Vision-backed SupportOcr: single pass for servant names + NP level,
/// plus targeted crops for level badge and 3 skill slots.
pub struct NativeSupportOcr;

impl NativeSupportOcr {
    pub fn new() -> Self {
        Self
    }
}

impl Default for NativeSupportOcr {
    fn default() -> Self {
        Self::new()
    }
}

impl NativeSupportOcr {
    /// Read the 3 active skill levels (`1..=10`; `0` = locked empty slot) anchored strictly to a
    /// card's rigid bottom edge (`card_bot - 27 .. card_bot - 10`).
    ///
    /// Primary path is sub-millisecond 2D fixed-window pixel template matching (42/42 = 100% on
    /// live 1080p/720p & 4:2:0 lossy frames). Only when a slot has dark icon outlines AND the 2D
    /// template is uncertain (`None`) does it escalate to raw 3x Vision Accurate (24/24 on `10`).
    /// If an unlocked slot still fails both recognizers, returns `None` instead of writing a fake `0`.
    fn read_card_skills(
        ocr_src: &RgbImage,
        card_bot: i32,
        allow_vision_fallback: bool,
    ) -> Option<[u32; 3]> {
        let fw = fgo_device::LOGIC_WIDTH;
        let fh = fgo_device::LOGIC_HEIGHT;
        let sy0 = (card_bot - 27).max(0) as u32;
        let sy1 = ((card_bot - 10).max(0) as u32).min(fh);
        if sy1 < sy0 + 10 {
            return None;
        }
        let mut sk = [0u32; 3];
        let mut any_unread_unlocked = false;
        for (i, &slot_lx) in SUPPORT_SKILL_SLOT_XS.iter().enumerate() {
            let sx0 = slot_lx.saturating_sub(2);
            let sx1 = (slot_lx + 30).min(fw);
            if let Some(v) = pixel_skill_level_in_card(ocr_src, slot_lx, card_bot) {
                sk[i] = v;
            } else if slot_has_dark_outline(ocr_src, sx0, sy0, sx1, sy1) {
                let mut recovered = None;
                if allow_vision_fallback {
                    let boxes = ocr_roi_logical(ocr_src, sx0, sy0, sx1, sy1, 3);
                    recovered = boxes.iter().find_map(|b| parse_skill_slot(&b.text));
                }
                if let Some(v) = recovered {
                    sk[i] = v;
                } else {
                    any_unread_unlocked = true;
                }
            }
        }
        if !any_unread_unlocked && sk.iter().any(|&v| v > 0) {
            Some(sk)
        } else {
            None
        }
    }

    /// Parse one isolated Support card (`card`) using card-boundary-cropped local Vision OCR for
    /// the left info half (`x=45..720`, strictly excluding Master level and neighbor cards) and
    /// card-bottom-locked 2D pixel template matching for the right skill icons.
    fn parse_single_card(
        &mut self,
        ocr_src: &RgbImage,
        card: SupportCardFrame,
        full_ocr: &[OcrBox],
    ) -> Option<SupportRow> {
        let fh = fgo_device::LOGIC_HEIGHT as i32;
        let is_complete = !card.clipped_top && !card.clipped_bot;

        // Collect OCR boxes strictly belonging to this card.
        // - For complete cards: always run 1 targeted single-card local Vision OCR (`x=45..720`)
        //   so relative text height jumps from ~2.8% (full-screen) to ~11% (near-100% recall on
        //   servant name, portrait level, and yellow/white NP level).
        // - For edge-clipped cards: reuse `full_ocr` slice in 0ms when available; fall back to 1
        //   local crop only when called standalone without `full_ocr`.
        let local_boxes: Vec<OcrBox>;
        let card_items: Vec<&OcrBox> = if is_complete {
            let cy0 = card.vis_top.max(0) as u32;
            let cy1 = card.vis_bot.min(fh) as u32;
            local_boxes = if cy1 >= cy0 + 20 {
                ocr_roi_logical(ocr_src, 45, cy0, 720, cy1, 1)
            } else {
                Vec::new()
            };
            local_boxes.iter().collect()
        } else {
            let sliced: Vec<&OcrBox> = full_ocr
                .iter()
                .filter(|b| {
                    b.x0 < 720.0
                        && b.cy() >= (card.vis_top - 4) as f64
                        && b.cy() <= (card.vis_bot + 4) as f64
                })
                .collect();
            if !sliced.is_empty() || full_ocr.iter().any(|b| b.cy() >= 180.0) {
                sliced
            } else {
                let cy0 = card.vis_top.max(0) as u32;
                let cy1 = card.vis_bot.min(fh) as u32;
                local_boxes = if cy1 >= cy0 + 20 {
                    ocr_roi_logical(ocr_src, 45, cy0, 720, cy1, 1)
                } else {
                    Vec::new()
                };
                local_boxes.iter().collect()
            }
        };

        let anc = card_items.iter().copied().find(|it| {
            it.x0 >= 220.0
                && it.x0 < 330.0
                && it.text.contains("从者")
                && !it.text.contains("客将")
        });
        let np_anc = card_items
            .iter()
            .copied()
            .find(|it| it.x0 >= 220.0 && it.x0 < 330.0 && it.text.contains("宝具"));

        let ay = anc
            .map(|a| a.cy().round() as i32)
            .or_else(|| np_anc.map(|a| a.cy().round() as i32 - 35))
            .unwrap_or(card.top + 105);

        let mut name_items: Vec<&OcrBox> = card_items
            .iter()
            .copied()
            .filter(|it| it.x0 >= 320.0 && it.x0 < 715.0 && (it.cy() - ay as f64).abs() <= 22.0)
            .collect();
        name_items.sort_by(|a, b| a.x0.total_cmp(&b.x0));
        let mut servant_name: String = name_items
            .iter()
            .map(|i| i.text.as_str())
            .collect::<String>()
            .trim()
            .to_string();
        if servant_name.is_empty() {
            if let Some(a) = anc {
                if let Some(pos) = a.text.find("从者") {
                    let tail = a.text[pos + "从者".len()..].trim();
                    if !tail.is_empty() {
                        servant_name = tail.to_string();
                    }
                }
            }
        }
        // Skip empty/unreadable sliver cards that don't even show a servant name.
        if servant_name.is_empty() {
            return None;
        }
        // Story-masked NPC (`Unknown`, `等级??`, `??? 等级?`, `[?][?][?]`) has no readable stats;
        // skip all fallback retries to save ~250ms on page 0.
        let is_masked_npc = servant_name.eq_ignore_ascii_case("unknown");

        // NP level: accept `x0 >= 220.0` so merged `"宝具 <NP Name> 等级N"` boxes are never dropped.
        let mut np_items: Vec<&OcrBox> = card_items
            .iter()
            .copied()
            .filter(|it| {
                it.x0 >= 220.0
                    && it.x0 < 715.0
                    && it.cy() >= (ay + 14) as f64
                    && it.cy() <= (ay + 58) as f64
            })
            .collect();
        np_items.sort_by(|a, b| a.x0.total_cmp(&b.x0));
        let np_text: String = np_items.iter().map(|i| i.text.as_str()).collect();
        let mut np_level = parse_np_level(&np_text);
        if np_level.is_none() && is_complete && !is_masked_npc {
            let ny0 = (ay + 14).max(card.vis_top).max(0) as u32;
            let ny1 = (ay + 56).min(card.vis_bot).min(fh) as u32;
            if ny1 >= ny0 + 12 {
                let np_boxes = ocr_roi_logical(ocr_src, 240, ny0, 720, ny1, 2);
                let retry_text: String = np_boxes.iter().map(|b| b.text.as_str()).collect();
                np_level = parse_np_level(&retry_text)
                    .or_else(|| np_boxes.iter().find_map(|b| parse_np_level(&b.text)));
            }
        }

        // Portrait level: anchored strictly to `card.top`, with `x0 >= 40.0` so merged class-badge
        // prefixes like `"32級120/120"` (`x0=56`) are never dropped. Skip when top-clipped.
        let mut level = if card.clipped_top {
            None
        } else {
            card_items
                .iter()
                .copied()
                .filter(|it| {
                    it.x0 >= 40.0
                        && it.x1 <= 235.0
                        && it.cy() >= (card.top + 2) as f64
                        && it.cy() <= (card.top + 52) as f64
                })
                .find_map(|b| parse_level(&b.text))
        };
        if level.is_none() && !card.clipped_top && !is_masked_npc {
            let fy0 = card.vis_top.max(0) as u32;
            let fy1 = (card.top + 50).min(card.vis_bot).min(fh) as u32;
            if fy1 >= fy0 + 12 {
                let lv_boxes = ocr_roi_logical(ocr_src, 45, fy0, 225, fy1, 2);
                level = lv_boxes.iter().find_map(|b| parse_level(&b.text));
            }
        }

        // Skill levels: locked to `card.bot - 27 .. card.bot - 10`; skip when bottom-clipped.
        let skills = if card.clipped_bot || is_masked_npc {
            None
        } else {
            Self::read_card_skills(ocr_src, card.bot, true)
        };

        // Ensure `edge_clip_tag()` reflects exact card-frame clipping even for Friend+Comment cards
        // where `从者` shifts +14px down relative to `card.top`.
        let effective_ay = if card.clipped_top && level.is_none() {
            ay.min(245)
        } else if card.clipped_bot && skills.is_none() {
            ay.max(665)
        } else {
            ay
        };
        let click_y = ((card.vis_top + card.vis_bot) / 2).clamp(220, (fh - 60).max(220));
        Some(SupportRow {
            anchor_y: effective_ay,
            servant_name,
            level,
            np_level,
            skills,
            click: (480, click_y),
        })
    }

    fn parse_rows_from_items(
        &mut self,
        ocr_src: &RgbImage,
        items: &[OcrBox],
    ) -> Vec<SupportRow> {
        let fh = fgo_device::LOGIC_HEIGHT;
        let fw = fgo_device::LOGIC_WIDTH;
        let mut anchors: Vec<&OcrBox> = items
            .iter()
            .filter(|it| {
                it.x0 >= 220.0
                    && it.x0 < 330.0
                    && it.text.contains("从者")
                    && !it.text.contains("客将")
            })
            .collect();
        anchors.sort_by(|a, b| a.cy().total_cmp(&b.cy()));

        let mut rows = Vec::new();
        for anc in anchors {
            let ay = anc.cy().round() as i32;
            let mut name_items: Vec<&OcrBox> = items
                .iter()
                .filter(|it| it.x0 >= 320.0 && it.x0 < 780.0 && (it.cy() - ay as f64).abs() <= 22.0)
                .collect();
            name_items.sort_by(|a, b| a.x0.total_cmp(&b.x0));
            let mut servant_name: String = name_items
                .iter()
                .map(|i| i.text.as_str())
                .collect::<String>()
                .trim()
                .to_string();
            // Bottom-row Vision OCR occasionally merges `从者 南丁格尔` / `从者罗宾汉` into the anchor box.
            if servant_name.is_empty() {
                if let Some(pos) = anc.text.find("从者") {
                    let tail = anc.text[pos + "从者".len()..].trim();
                    if !tail.is_empty() {
                        servant_name = tail.to_string();
                    }
                }
            }

            let mut np_items: Vec<&OcrBox> = items
                .iter()
                .filter(|it| {
                    it.x0 >= 220.0
                        && it.x0 < 780.0
                        && it.cy() >= (ay + 14) as f64
                        && it.cy() <= (ay + 58) as f64
                })
                .collect();
            np_items.sort_by(|a, b| a.x0.total_cmp(&b.x0));
            let np_text: String = np_items.iter().map(|i| i.text.as_str()).collect();
            let np_level = parse_np_level(&np_text);

            let mut level = items
                .iter()
                .filter(|it| {
                    it.x0 >= 40.0
                        && it.x1 <= 240.0
                        && it.cy() >= (ay - 104) as f64
                        && it.cy() <= (ay - 52) as f64
                })
                .find_map(|b| parse_level(&b.text));
            if level.is_none() && ay >= 252 && !servant_name.is_empty() {
                let fy0 = (ay - 104).max(180) as u32;
                let fy1 = (ay - 48).max(180) as u32;
                if fy1 >= fy0 + 12 {
                    let lv_boxes = ocr_roi_logical(ocr_src, 45, fy0, 225, fy1, 2);
                    level = lv_boxes.iter().find_map(|b| parse_level(&b.text));
                }
            }

            let sy0 = (ay + 44).max(0) as u32;
            let sy1 = ((ay + 72).max(0) as u32).min(fh);
            let skills = if sy1 >= sy0 + 14 {
                let slots = [(832u32, 866u32), (877, 911), (922, 956)];
                let mut sk = [0u32; 3];
                let mut any_unread_unlocked = false;
                for (i, &(sx0, sx1)) in slots.iter().enumerate() {
                    if let Some(v) = pixel_skill_level_roi(ocr_src, sx0, sy0, sx1, sy1) {
                        sk[i] = v;
                    } else if !servant_name.is_empty()
                        && slot_has_dark_outline(ocr_src, sx0.saturating_sub(2), sy0, sx1, sy1)
                    {
                        let boxes = ocr_roi_logical(
                            ocr_src,
                            sx0.saturating_sub(2),
                            sy0,
                            sx1.min(fw),
                            sy1,
                            3,
                        );
                        if let Some(v) = boxes.iter().find_map(|b| parse_skill_slot(&b.text)) {
                            sk[i] = v;
                        } else {
                            any_unread_unlocked = true;
                        }
                    }
                }
                if !any_unread_unlocked && sk.iter().any(|&v| v > 0) {
                    Some(sk)
                } else {
                    None
                }
            } else {
                None
            };

            let click_y = ay.clamp(220, (fh as i32 - 60).max(220));
            rows.push(SupportRow {
                anchor_y: ay,
                servant_name,
                level,
                np_level,
                skills,
                click: (480, click_y),
            });
        }
        rows
    }
}

impl SupportOcr for NativeSupportOcr {
    fn read_rows(&mut self, frame: &RgbImage) -> Vec<SupportRow> {
        let cards = detect_support_card_frames(frame);
        if !cards.is_empty() {
            let rows: Vec<SupportRow> = cards
                .into_iter()
                .filter_map(|card| self.parse_single_card(frame, card, &[]))
                .collect();
            if !rows.is_empty() {
                return rows;
            }
        }
        let items = ocr_roi_logical(frame, 45, 180, 1040, 720, 1);
        self.parse_rows_from_items(frame, &items)
    }

    fn read_rows_with_context(
        &mut self,
        frame: &RgbImage,
        hd_frame: Option<&RgbImage>,
        full_ocr: &[OcrBox],
    ) -> Vec<SupportRow> {
        let ocr_src = hd_frame.unwrap_or(frame);
        let cards = detect_support_card_frames(ocr_src);
        if !cards.is_empty() {
            let rows: Vec<SupportRow> = cards
                .into_iter()
                .filter_map(|card| self.parse_single_card(ocr_src, card, full_ocr))
                .collect();
            if !rows.is_empty() {
                return rows;
            }
        }
        let has_anchor = full_ocr.iter().any(|it| {
            it.x0 >= 220.0
                && it.x0 < 330.0
                && it.text.contains("从者")
                && !it.text.contains("客将")
        });
        if has_anchor {
            self.parse_rows_from_items(ocr_src, full_ocr)
        } else {
            let items = ocr_roi_logical(ocr_src, 45, 180, 1040, 720, 1);
            self.parse_rows_from_items(ocr_src, &items)
        }
    }
}
