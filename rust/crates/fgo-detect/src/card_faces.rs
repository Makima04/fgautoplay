//! Graphical features only. Text recognition and the lifetime of a battle belong to fgo-scene.
use crate::{match_template, Rect, Template};
use image::{imageops::crop_imm, RgbImage};
use std::array::from_fn;

const PITCH: u32 = 257;
const FACE_W: u32 = 48;
const FACE_H: u32 = 24;
// Normalized squared error for the small sliding patch, from the offline grouping comparison.
const FACE_ERROR: f64 = 0.025;

fn face_at(image: &RgbImage, x: u32, y: u32) -> Template {
    let tile = crop_imm(image, x, y, FACE_W, FACE_H).to_image();
    Template::from_rgb("card face", FACE_W, FACE_H, tile.into_raw())
}

fn card_x(i: usize) -> u32 {
    104 + PITCH * i as u32
}

fn matches_card(cards: &RgbImage, i: usize, face: &Template) -> bool {
    let x = card_x(i);
    match_template(
        cards,
        face,
        Rect::new(x - 7, 434, x + FACE_W + 6, 498),
        FACE_ERROR,
    )
    .found()
}

/// Group by local appearance only. Indices are representative cards, never frontline slots.
pub fn face_groups(cards: &RgbImage) -> [usize; 5] {
    let mut groups = from_fn(|i| i);
    if cards.dimensions() != (1280, 720) {
        return groups;
    }
    let faces: [_; 5] = from_fn(|i| face_at(cards, card_x(i), 454));
    for i in 0..5 {
        if groups[i] != i {
            continue;
        }
        for j in i + 1..5 {
            if groups[j] == j && matches_card(cards, i, &faces[j]) {
                groups[j] = i;
            }
        }
    }
    groups
}

type Palette = [f32; 512];
// Field and card illustrations differ in pose. Compare their color distributions using
// the Bhattacharyya coefficient (dot product of square-root normalized histograms).
fn palette(f: &RgbImage, x: u32, y: u32, w: u32, h: u32) -> Palette {
    let mut bins = [0.; 512];
    for row in y..y + h {
        for col in x..x + w {
            let [r, g, b] = f.get_pixel(col, row).0.map(|v| (v / 32) as usize);
            bins[r * 64 + g * 8 + b] += 1.;
        }
    }
    bins.map(|v| (v / (w * h) as f32).sqrt())
}

struct Field {
    colors: [Palette; 3],
    faces: [Template; 3],
    support: Option<usize>,
    repeated: [[bool; 3]; 3],
    ids: [i32; 3],
}

fn field_x(slot: usize) -> u32 {
    139 + 318 * slot as u32
}

fn same_face(field: &RgbImage, slot: usize, face: &Template) -> bool {
    let x = field_x(slot);
    match_template(
        field,
        face,
        Rect::new(x - 7, 440, x + FACE_W + 7, 478),
        FACE_ERROR,
    )
    .found()
}

#[derive(Default)]
pub struct CardFaces {
    field: Option<Box<Field>>,
    support_face: Option<Template>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CardOwners {
    /// Best estimates for the existing solver, always within 0..3.
    pub slots: [usize; 5],
    /// No reliable way to resolve a tie (e.g. unreadable badge on identical artwork).
    pub uncertain: [bool; 5],
}

impl CardFaces {
    pub fn capture(&mut self, frame: &RgbImage, ids: [i32; 3], support: Option<usize>) {
        if frame.dimensions() != (1280, 720) {
            *self = Self::default();
            return;
        }
        let support = support.filter(|&s| s < 3);
        let faces = from_fn(|s| face_at(frame, field_x(s), 447));
        let repeated = from_fn(|i| from_fn(|j| i != j && same_face(frame, i, &faces[j])));
        // A slot can change its occupant without changing its index (death/order change),
        // or its artwork without changing its servant ID (transformation).
        let unchanged = self.field.as_ref().is_some_and(|old| {
            old.support == support
                && old.ids == ids
                && (0..3).all(|s| same_face(frame, s, &old.faces[s]))
        });
        if !unchanged {
            self.support_face = None;
        }
        self.field = Some(Box::new(Field {
            colors: from_fn(|i| palette(frame, 120 + 318 * i as u32, 421, 87, 69)),
            faces,
            support,
            repeated,
            ids,
        }));
    }

    pub fn resolve(&mut self, cards: &RgbImage, badges: [bool; 5]) -> CardOwners {
        let Some(field) = self
            .field
            .as_ref()
            .filter(|_| cards.dimensions() == (1280, 720))
        else {
            return CardOwners {
                slots: crate::cluster_card_portraits(cards),
                uncertain: [true; 5],
            };
        };
        let groups = face_groups(cards);
        let scores: [[f32; 3]; 5] = from_fn(|i| {
            let p = palette(cards, 76 + PITCH * i as u32, 440, 108, 58);
            from_fn(|s| field.colors[s].iter().zip(&p).map(|(x, y)| x * y).sum())
        });
        let mut marked = badges;
        let sup = field.support;
        let shared = sup.is_some_and(|s| {
            (0..3).any(|j| {
                j != s
                    && (field.repeated[s][j]
                        || field.repeated[j][s]
                        || (field.ids[s] > 0 && field.ids[j] == field.ids[s]))
            })
        });
        // Only direct text evidence may seed the cache. Never transfer an inferred
        // label between cards or turns when the support has a possible twin.
        if sup.is_some() && !shared {
            if let Some(i) = badges.iter().position(|&v| v) {
                self.support_face = Some(face_at(cards, card_x(i), 454));
                marked = from_fn(|i| (0..5).any(|j| badges[j] && groups[i] == groups[j]));
            } else if let Some(face) = &self.support_face {
                marked = from_fn(|i| matches_card(cards, i, face));
            }
        } else {
            self.support_face = None;
        }
        let mut uncertain = [false; 5];
        let slots = from_fn(|i| {
            if let Some(s) = sup.filter(|_| marked[i]) {
                return s;
            }
            let weights: [f32; 3] = from_fn(|s| {
                (0..5)
                    .filter(|&j| groups[j] == groups[i] && marked[i] == marked[j])
                    .map(|j| scores[j][s])
                    .sum()
            });
            let winner = (0..3)
                .max_by(|&a, &b| weights[a].total_cmp(&weights[b]))
                .unwrap();
            let twin = (0..3).find(|&s| field.repeated[winner][s] || field.repeated[s][winner]);
            if let Some(other) = twin {
                uncertain[i] = true;
                if Some(winner) == sup {
                    return other;
                }
            }
            uncertain[i] |= marked[i] && sup.is_none();
            winner
        });
        CardOwners { slots, uncertain }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    fn field(colors: [[u8; 3]; 3]) -> RgbImage {
        RgbImage::from_fn(1280, 720, |x, _| Rgb(colors[((x / 318) as usize).min(2)]))
    }

    #[test]
    fn twins_use_individual_badges_even_when_field_ids_are_missing() {
        let twin = [20, 180, 90];
        let sf = field([twin, twin, [200, 10, 80]]);
        let cf = RgbImage::from_pixel(1280, 720, Rgb(twin));
        for slot in [0, 1] {
            let mut tracker = CardFaces::default();
            tracker.capture(&sf, [0; 3], Some(slot));
            let marked = [true, false, false, true, false];
            let result = tracker.resolve(&cf, marked);
            assert_eq!(
                result.slots,
                marked.map(|b| if b { slot } else { 1 - slot })
            );
            assert_eq!(result.uncertain, marked.map(|b| !b));
            assert!(tracker.support_face.is_none());
            assert_eq!(tracker.resolve(&cf, [false; 5]).uncertain, [true; 5]);
        }
    }

    #[test]
    fn support_template_lifetime_follows_slot_identity_and_artwork() {
        let colors = [[140, 30, 80], [80, 40, 150], [0, 180, 90]];
        let sf = field(colors);
        let cf = RgbImage::from_pixel(1280, 720, Rgb(colors[1]));
        let mut tracker = CardFaces::default();
        for (next, ids, slot) in [
            (&sf, [1, 2, 3], Some(0)),
            (&sf, [1, 4, 3], Some(1)),
            (&sf, [1, 2, 3], None),
            (
                &field([colors[0], [20, 220, 50], colors[2]]),
                [1, 2, 3],
                Some(1),
            ),
        ] {
            tracker.capture(&sf, [1, 2, 3], Some(1));
            tracker.resolve(&cf, [false, true, false, false, false]);
            tracker.capture(&sf, [1, 2, 3], Some(1));
            assert!(tracker.support_face.is_some());
            tracker.capture(next, ids, slot);
            assert!(tracker.support_face.is_none());
        }
        tracker.capture(&sf, [1, 1, 3], Some(1));
        tracker.resolve(&cf, [true; 5]);
        assert!(
            tracker.support_face.is_none(),
            "same ID forbids transfer even with different art"
        );
    }

    #[test]
    fn missing_or_truncated_frames_keep_estimates_uncertain() {
        let tiny = RgbImage::new(20, 32);
        let mut tracker = CardFaces::default();
        tracker.capture(&tiny, [0; 3], Some(3));
        let owners = tracker.resolve(&tiny, [true; 5]);
        assert!(owners.slots.iter().all(|&s| s < 3));
        assert_eq!(owners.uncertain, [true; 5]);
    }
}
