//! Match the inner glyph of an ally class emblem. The rim changes with rarity
//! and Grand status. Zero-mean normalized correlation removes the brightness bias.
use image::{imageops, RgbImage};
use std::sync::OnceLock;

macro_rules! icon {
    ($name:literal) => {
        include_bytes!(concat!("../../../../data/ui_icons/classes/", $name, ".png")) as &[u8]
    };
}

// Index matches the class codes in the battle database. Beast and UnBeast
// have byte-identical icons. The name resolver distinguishes those variants.
const ICONS: [&[u8]; 15] = [
    icon!("shielder"),
    icon!("saber"),
    icon!("archer"),
    icon!("lancer"),
    icon!("rider"),
    icon!("caster"),
    icon!("assassin"),
    icon!("berserker"),
    icon!("ruler"),
    icon!("avenger"),
    icon!("alterEgo"),
    icon!("moonCancer"),
    icon!("foreigner"),
    icon!("pretender"),
    icon!("beast"),
];

struct Bank {
    side: u32,
    patterns: Vec<Vec<f32>>,
}

fn normalize(values: &mut [f32]) -> bool {
    let mean = values.iter().sum::<f32>() / values.len() as f32;
    let mut norm = 0.;
    for v in values.iter_mut() {
        *v -= mean;
        norm += *v * *v;
    }
    if norm <= f32::EPSILON {
        return false;
    }
    let inv = 1. / norm.sqrt();
    for v in values {
        *v *= inv;
    }
    true
}

impl Bank {
    fn new(size: u32, side: u32) -> Self {
        let border = (size - side) / 2;
        let patterns = ICONS
            .iter()
            .map(|bytes| {
                let icon = image::load_from_memory(bytes)
                    .expect("embedded class icon")
                    .to_luma8();
                let scaled = imageops::resize(&icon, size, size, imageops::FilterType::Triangle);
                let patch = imageops::crop_imm(&scaled, border, border, side, side).to_image();
                let mut data: Vec<_> = patch.into_raw().into_iter().map(f32::from).collect();
                assert!(normalize(&mut data));
                data
            })
            .collect();
        Self { side, patterns }
    }

    fn identify(&self, frame: &RgbImage, x: u32, y: u32, radius: u32) -> Option<u8> {
        let half = self.side / 2;
        if frame.dimensions() != (1280, 720) || x < half + radius || x > 1280 - half - radius {
            return None;
        }
        let mut scores = [0f32; ICONS.len()];
        let mut patch = vec![0.; (self.side * self.side) as usize];
        for cy in y - radius..=y + radius {
            for cx in x - radius..=x + radius {
                for (dy, row) in patch.chunks_exact_mut(self.side as usize).enumerate() {
                    for (dx, value) in row.iter_mut().enumerate() {
                        let [r, g, b] = frame
                            .get_pixel(cx - half + dx as u32, cy - half + dy as u32)
                            .0;
                        *value = 0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32;
                    }
                }
                if !normalize(&mut patch) {
                    continue;
                }
                for (score, pat) in scores.iter_mut().zip(&self.patterns) {
                    let corr = pat.iter().zip(&patch).map(|(a, b)| a * b).sum::<f32>();
                    *score = score.max(corr);
                }
            }
        }
        // On formation/HUD fixtures real bow scores exceed .80 and distractors
        // stay below .40. Reject weak or competing matches rather than forcing a class.
        let mut strong = scores.iter().enumerate().filter(|(_, s)| **s >= 0.70);
        let (id, _) = strong.next()?;
        strong.next().is_none().then_some(id as u8)
    }
}

pub fn formation_class(frame: &RgbImage, slot_left: u32) -> Option<u8> {
    static BANK: OnceLock<Bank> = OnceLock::new();
    BANK.get_or_init(|| Bank::new(80, 32))
        .identify(frame, slot_left.checked_add(35)?, 176, 5)
}

pub fn field_class(frame: &RgbImage, pos: usize) -> Option<u8> {
    if pos >= 3 {
        return None;
    }
    static BANK: OnceLock<Bank> = OnceLock::new();
    BANK.get_or_init(|| Bank::new(100, 38))
        .identify(frame, 65 + 318 * pos as u32, 670, 2)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(name: &str) -> RgbImage {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts")
            .join(name);
        image::open(path).unwrap().into_rgb8()
    }
    #[test]
    fn ordinary_and_grand_emblems_match_the_same_class() {
        let frame = fixture("raw/grand_duel/archer_v_hud.png");
        assert_eq!([0, 1, 2].map(|i| field_class(&frame, i)), [Some(2); 3]);
        assert_eq!(field_class(&frame, 3), None);
        let frame = fixture("raw/grand_duel/archer_vii_formation.png");
        assert_eq!(
            [40, 238, 435].map(|x| formation_class(&frame, x)),
            [Some(2); 3]
        );
        assert_eq!(formation_class(&frame, 657), None);
    }
    #[test]
    fn extra_class_and_missing_slot_are_distinguished() {
        let frame = fixture("raw/09_formation.png");
        assert_eq!(
            [40, 238, 435, 657, 858, 1059].map(|x| formation_class(&frame, x)),
            [Some(11), Some(5), Some(7), Some(5), Some(5), None]
        );
        assert_eq!(field_class(&RgbImage::new(1280, 720), 0), None);
        assert_eq!(field_class(&RgbImage::new(25, 40), 1), None);
    }
}
