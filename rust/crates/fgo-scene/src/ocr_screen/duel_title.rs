//! Read the centered Grand Duel challenge title independently of the dimmed list behind it.
use super::{duel_stage, OcrBox};
use crate::vision_ocr::{ocr_image, ocr_image_accurate_en};
use image::{
    imageops::{crop_imm, resize, FilterType},
    RgbImage,
};

/// Stretch the condensed Roman font and separate white ink from the translucent banner.
/// All text, including the rank, is still recognized by Vision.
fn title_strip(frame: &RgbImage, left: u32, top: u32, width: u32, height: u32) -> RgbImage {
    let crop = crop_imm(frame, left, top, width, height).to_image();
    let mut strip = resize(&crop, width * 4, height * 2, FilterType::CatmullRom);
    for pixel in strip.pixels_mut() {
        let white = pixel[0].min(pixel[1]).min(pixel[2]);
        let ink = white.saturating_sub(110).saturating_mul(3);
        pixel.0 = [255 - ink; 3];
    }
    strip
}

fn checked_stage(title: &str, rank: &str) -> Option<u8> {
    if title.contains("认定战") || title.contains("通关后") {
        return None;
    }
    if title.starts_with("冠位解放战") && !title.contains("钻研战") {
        return Some(0);
    }
    if !title.starts_with("冠位钻研战") || !title.contains([']', '］', '】', '〕']) {
        return None;
    }
    let stage = duel_stage(&title.replace('〕', "］"))?;
    if !rank
        .chars()
        .all(|c| matches!(c, 'I' | 'i' | 'V' | 'v' | 'Ⅰ'..='Ⅶ'))
    {
        return None;
    }
    let suffix = duel_stage(&format!("钻研战{rank}"))?;
    (stage == suffix && (1..=7).contains(&stage)).then_some(stage)
}

fn join_title(line: &mut [OcrBox]) -> String {
    line.sort_by(|a, b| a.x0.total_cmp(&b.x0));
    line.iter()
        .flat_map(|b| b.text.chars())
        .filter(|c| !c.is_whitespace())
        .collect()
}

/// Use the logical frame already normalized by the device, regardless of its native size.
/// Never use the configured target as an OCR hint.
pub(crate) fn read_duel_stage(frame: &RgbImage, boxes: &[OcrBox]) -> (Option<u8>, String) {
    if frame.dimensions() != (1280, 720) {
        return (None, "invalid_logical_frame".into());
    }
    // Expand symmetrically for longer class names. The right side can contain a
    // separate event caption, so only the left edge of the title is an anchor.
    let left = boxes
        .iter()
        .filter(|b| {
            (85.0..=155.0).contains(&b.cy())
                && (270.0..640.0).contains(&b.x0)
                && b.text.contains("冠位")
        })
        .map(|b| (b.x0 as u32).saturating_sub(16))
        .min()
        .unwrap_or(440)
        .min(440);
    let width = 1280 - 2 * left;
    let mut line = ocr_image(&title_strip(frame, left, 90, width, 64));
    let title = join_title(&mut line);
    if title.starts_with("冠位解放战") {
        return (checked_stage(&title, ""), title);
    }
    let Some(last) = line.last() else {
        return (None, "empty_title".into());
    };
    let right = left + (last.x1 / 4.).round() as u32;
    if right <= 640 || right >= left + width {
        return (None, title);
    }
    // The final glyphs lie just inside the title box. Include side bearings and
    // exclude the body below the header. OCR on the full line alone can drop an I.
    let suffix = ocr_image_accurate_en(&title_strip(frame, right - 44, 100, 52, 44));
    let rank = match suffix.as_slice() {
        [b] => b.text.trim(),
        _ => "",
    };
    (
        checked_stage(&title, rank),
        format!("title={title:?} rank={rank:?}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn split_title_uses_reading_order_and_rejects_trailing_caption() {
        let label = |text: &str, x0| OcrBox {
            text: text.into(),
            x0,
            x1: x0 + 100.,
            y0: 16.,
            y1: 80.,
            score: 1.,
        };
        let mut boxes = vec![label("VII", 1100.), label("冠位钻研战［弓兵］", 60.)];
        assert_eq!(checked_stage(&join_title(&mut boxes), "VII"), Some(7));
        boxes.push(label("限时", 1250.));
        assert_eq!(checked_stage(&join_title(&mut boxes), "VII"), None);
    }
    #[test]
    fn challenge_requires_an_independent_complete_rank() {
        for (i, rank) in ["I", "II", "III", "IV", "V", "VI", "VII"]
            .iter()
            .enumerate()
        {
            let title = format!("冠位钻研战〔职阶〕{rank}");
            assert_eq!(checked_stage(&title, rank), Some(i as u8 + 1));
            for wrong in ["", "V", "VI", "VII", "VIl", "VIII", "VI限时"] {
                if wrong != *rank {
                    assert_eq!(checked_stage(&title, wrong), None);
                }
            }
        }
        for title in [
            "冠位认定战［弓兵］VII",
            "冠位钻研战［弓兵］VII通关后",
            "冠位钻研战［弓兵］VII限时",
            "冠位钻研战［弓兵］",
            "VII",
        ] {
            assert_eq!(checked_stage(title, "VII"), None);
        }
        assert_eq!(checked_stage("冠位解放战", ""), Some(0));
    }
}
