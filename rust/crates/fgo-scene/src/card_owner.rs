//! One tracker per battle, shared by the live and replay paths.
use crate::vision_ocr::{ocr_roi, OcrBox};
use fgo_detect::{
    card_faces::{CardFaces, CardOwners},
    Detect,
};
use image::{imageops, RgbImage};

fn labels<const N: usize>(boxes: &[OcrBox], pitch: f64) -> [bool; N] {
    let mut out = [false; N];
    for b in boxes {
        if b.text.contains("助战")
            || b.text.contains("助戰")
            || b.text.to_ascii_lowercase().contains("support")
        {
            let i = ((b.x0 + b.x1) * 0.5 / pitch) as usize;
            if i < N {
                out[i] = true;
            }
        }
    }
    out
}

fn command_badges(frame: &RgbImage) -> [bool; 5] {
    if frame.dimensions() != (1280, 720) {
        return [false; 5];
    }
    // Isolate each text badge from crit percentages and recognize all five in one pass.
    let mut strip = RgbImage::new(5 * 136, 64);
    for i in 0..5 {
        let patch = imageops::crop_imm(frame, 136 + 257 * i, 408, 100, 39).to_image();
        imageops::replace(&mut strip, &patch, i64::from(18 + 136 * i), 12);
    }
    labels(&ocr_roi(&strip, 0, 0, 680, 64, 3), 136.)
}

#[derive(Default)]
pub(crate) struct OwnerTracker(CardFaces);

impl OwnerTracker {
    pub(crate) fn capture(
        &mut self,
        detect: &Detect,
        frame: &RgbImage,
        ids: [i32; 3],
        formation: Option<usize>,
    ) -> Option<usize> {
        let flags = labels::<3>(&ocr_roi(frame, 0, 378, 1280, 429, 2), 318.);
        let slot = match flags.iter().filter(|&&b| b).count() {
            1 => flags.iter().position(|&x| x),
            0 => formation.or_else(|| detect.detect_support_field_slot(frame)),
            _ => formation,
        };
        self.0.capture(frame, ids, slot);
        slot
    }

    pub(crate) fn resolve(&mut self, cards: &RgbImage) -> CardOwners {
        self.0.resolve(cards, command_badges(cards))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_cn_and_en_badges_in_separate_tiles() {
        let label = |text: &str, x: f64| OcrBox {
            text: text.into(),
            x0: x,
            x1: x + 64.,
            y0: 12.,
            y1: 45.,
            score: 1.,
        };
        let boxes = [
            label("克制", 18.),
            label("+助战", 154.),
            label("助戰", 290.),
            label("SUPPORT", 562.),
        ];
        assert_eq!(labels::<5>(&boxes, 136.), [false, true, true, false, true]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn original_hands_and_alternate_frames_match_manual_slots() {
        use std::{collections::HashMap, path::Path};
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let recordings = root.join("artifacts/recordings");
        let detect = Detect::from_dir(&root.join("assets/cn"));
        let mut tracker = OwnerTracker::default();
        let mut previous = None;
        let mut taps = HashMap::new();
        let mut failures = Vec::new();
        let mut checked = 0;
        // Only the first four columns are inputs. No predictions feed back into the test.
        let fixtures =
            include_str!("../../../../docs/specs/2026-12/20261212_card_owner_results.tsv");
        for row in fixtures.lines().skip(1) {
            let mut cells = row.split('\t');
            let run = cells.next().unwrap();
            let turn = cells.next().unwrap();
            let cmd = cells.next().unwrap();
            let truth = cells.next().unwrap();
            let path = recordings.join(format!("{run}_manual/frames"));
            if !path.is_dir() {
                continue;
            }
            let alternate = cmd.starts_with("kf_cmd");
            if previous != Some((run, alternate)) {
                tracker = OwnerTracker::default();
                previous = Some((run, alternate));
            }
            if let Some(n) = cmd.strip_prefix("tap_") {
                taps.insert((run, turn), n.parse::<usize>().unwrap() - 1);
            }
            let attack = taps[&(run, turn)];
            let sf = image::open(path.join(format!("tap_{attack:04}.png")))
                .unwrap()
                .into_rgb8();
            let cf = image::open(path.join(format!("{cmd}.png")))
                .unwrap()
                .into_rgb8();
            // Include the duplicate-ID case without supplying the assist slot.
            let ids = if run == "20261212_110042" {
                [450, 142, 450]
            } else {
                [0; 3]
            };
            let slot = tracker.capture(&detect, &sf, ids, None);
            let result = tracker.resolve(&cf);
            let slots: String = result
                .slots
                .iter()
                .map(|&s| char::from(b'1' + s as u8))
                .collect();
            if slots != truth || slot != Some(2) || result.uncertain.contains(&true) {
                failures.push(format!(
                    "{run}/{cmd} expected {truth}, got {slots}, support {slot:?}, uncertain {:?}",
                    result.uncertain
                ));
            }
            checked += 1;
        }
        eprintln!("checked {checked} hands");
        assert!(failures.is_empty(), "{failures:#?}");
    }
}
