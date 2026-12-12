//! Offline experiment only. Run on macOS with cargo run --release -p fgo-scene --example card_owner_bench.
//! Printed slot numbers start at 1. No device, session rewriting or production policy changes.
use fgo_detect::{
    capture_field_servant_portraits, match_card_groups_to_slots_with_support, match_template,
    Detect, Rect, Template,
};
use fgo_scene::vision_ocr::ocr_roi;
use image::{imageops::crop_imm, RgbImage};
use std::{array::from_fn, path::Path, time::Instant};

type Hand = [usize; 5];
type Scores = [[f64; 3]; 5];
// Original skill tap, alternate keyframe (0 if unavailable), first card tap (previous tap = ATTACK), manually verified owners.
// A block id groups consecutive normal hands. 0 disables the deck experiment (special draws).
const RUNS: &[(&str, &[(usize, usize, usize, &str, u8)])] = &[
    (
        "20261212_110042",
        &[
            (24, 12, 57, "22113", 1),
            (61, 15, 62, "32231", 1),
            (71, 18, 72, "33121", 1),
            (75, 24, 76, "33121", 2),
            (79, 30, 80, "13213", 2),
            (83, 36, 84, "22231", 2),
            (87, 42, 94, "22313", 0),
        ],
    ),
    (
        "20261206_161817",
        &[
            (17, 8, 25, "13122", 1),
            (28, 23, 45, "12323", 1),
            (48, 32, 54, "11233", 1),
            (57, 38, 58, "12311", 2),
            (61, 45, 68, "31223", 2),
            (71, 50, 72, "21332", 2),
            (77, 0, 91, "22222", 0),
            (94, 70, 100, "22323", 0),
        ],
    ),
    (
        "20261209_094055",
        &[(3, 0, 34, "33333", 0), (37, 0, 38, "33331", 0)],
    ),
    (
        "20261211_204237",
        &[(3, 13, 40, "21132", 0), (43, 19, 56, "11233", 0)],
    ),
    (
        "20261211_230949",
        &[
            (9, 13, 55, "32312", 1),
            (61, 20, 76, "23323", 1),
            (91, 23, 92, "11112", 1),
        ],
    ),
];
fn digits(h: Hand) -> String {
    h.map(|v| char::from(b'1' + v as u8)).iter().collect()
}
fn mask(h: [bool; 5]) -> String {
    h.map(|v| if v { '1' } else { '0' }).iter().collect()
}
fn labels<const N: usize>(
    f: &RgbImage,
    y: u32,
    bottom: u32,
    scale: u32,
    pitch: f64,
    offset: f64,
) -> [bool; N] {
    let mut flags = [false; N];
    for b in ocr_roi(f, 0, y, 1280, bottom, scale) {
        if b.text.contains("助战")
            || b.text.contains("助戰")
            || b.text.to_ascii_lowercase().contains("support")
        {
            let idx = (((b.x0 + b.x1) * 0.5 - offset).max(0.) / pitch) as usize;
            if idx < N {
                flags[idx] = true;
            }
        }
    }
    flags
}
// FGO-py getCardGroup geometry, with the same search margins for larger crops.
// Cluster indices are arbitrary. Only pairwise equality is meaningful.
fn groups(f: &RgbImage, w: u32, h: u32) -> Hand {
    let mut result = [5; 5];
    let x = 128 - w / 2;
    let y = 466 - h / 2;
    for i in 0..5 {
        if result[i] != 5 {
            continue;
        }
        result[i] = i;
        let r = x + 257 * i as u32;
        let area = Rect::new(r - 7, y - 20, r + w + 6, y + h + 20);
        for (j, g) in result.iter_mut().enumerate().skip(i + 1) {
            if *g != 5 {
                continue;
            }
            let patch = crop_imm(f, x + 257 * j as u32, y, w, h).to_image();
            let t = Template::from_rgb("face", w, h, patch.into_raw());
            if match_template(f, &t, area, 0.025).found() {
                *g = i;
            }
        }
    }
    result
}
// A field portrait is in a different pose to the command card. Compare color distributions.
fn palette(f: &RgbImage, x: u32, y: u32, w: u32, h: u32) -> [f64; 512] {
    let mut bins = [0.; 512];
    for j in y..y + h {
        for i in x..x + w {
            let [r, g, b] = f.get_pixel(i, j).0.map(|c| (c / 32) as usize);
            bins[64 * r + 8 * g + b] += 1.;
        }
    }
    bins.map(|n| (n / f64::from(w * h)).sqrt())
}
fn colors(field: &RgbImage, cards: &RgbImage) -> Scores {
    let refs: [_; 3] = from_fn(|s| palette(field, 120 + 318 * s as u32, 421, 87, 69));
    from_fn(|i| {
        let p = palette(cards, 76 + 257 * i as u32, 440, 108, 58);
        from_fn(|s| refs[s].iter().zip(p.iter()).map(|(a, b)| a * b).sum())
    })
}
fn best(scores: &Scores) -> Hand {
    scores.map(|v| (0..3).max_by(|&a, &b| v[a].total_cmp(&v[b])).unwrap())
}
fn combine(mut scores: Scores, g: Hand, support: Option<usize>, badges: [bool; 5]) -> Scores {
    let raw = scores;
    for i in 0..5 {
        for s in 0..3 {
            let same = (0..5).filter(|&j| g[j] == g[i] && badges[j] == badges[i]);
            scores[i][s] = same.clone().map(|j| raw[j][s]).sum::<f64>() / same.count() as f64;
            if badges[i] && support.is_some_and(|p| p != s) {
                scores[i][s] = f64::NEG_INFINITY;
            }
        }
    }
    scores
}
// Online (past predictions only). Never force an infeasible allocation.
fn constrained(scores: &Scores, used: [usize; 3]) -> Hand {
    let mut answer = best(scores);
    let mut high = f64::NEG_INFINITY;
    for mut n in 0..243 {
        let mut counts = used;
        let mut sum = 0.;
        let cand = from_fn(|i| {
            let s = n % 3;
            n /= 3;
            counts[s] += 1;
            sum += scores[i][s];
            s
        });
        if counts.iter().all(|&v| v <= 5) && sum > high {
            high = sum;
            answer = cand;
        }
    }
    answer
}
// Isolate the five badge regions from the critical percentages and buff icons.
// Read the batch in a single Vision call. Keep the original OCR-only result for comparison.
fn badge_batch(cards: &RgbImage) -> [bool; 5] {
    let mut strip = RgbImage::new(5 * 136, 64);
    for i in 0..5 {
        let patch = crop_imm(cards, 136 + 257 * i, 408, 100, 39).to_image();
        image::imageops::replace(&mut strip, &patch, i64::from(18 + 136 * i), 12);
    }
    labels(&strip, 0, 64, 3, 136., 0.)
}

// Experimental only: a previously OCR-confirmed support face may reappear under buffs.
// This tests distinct artwork; identical artwork cannot establish ownership by itself.
#[derive(Default)]
struct SupportFace {
    slot: Option<usize>,
    face: Option<Template>,
}

impl SupportFace {
    fn recognize(&mut self, f: &RgbImage, slot: Option<usize>, mut flags: [bool; 5]) -> [bool; 5] {
        if self.slot != slot {
            self.slot = slot;
            self.face = None;
        }
        if slot.is_none() {
            return flags;
        }
        if let Some(i) = flags.iter().position(|&v| v) {
            let tile = crop_imm(f, 104 + 257 * i as u32, 454, 48, 24).to_image();
            self.face = Some(Template::from_rgb("support", 48, 24, tile.into_raw()));
        } else if let Some(face) = &self.face {
            for (i, badge) in flags.iter_mut().enumerate() {
                let x = 104 + 257 * i as u32;
                *badge = match_template(f, face, Rect::new(x - 7, 434, x + 54, 498), 0.025).found();
            }
        }
        flags
    }
}
fn main() {
    assert!(cfg!(target_os = "macos"), "Requires macOS Vision");
    let alternate = std::env::args().any(|s| s == "--keyframes");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let detect = Detect::from_dir(&root.join("assets/cn"));
    println!("run\tturn\tcommand\ttruth\tA\tA_late\tA_no_badges\tA_ocr_only\tC\tD\tD_deck\tfield_old\tfield_late\tfield_ocr\ttemplate\twide\tnarrow\tbatch\tD48\tD48_batch\tD48_wide\tD48_cache\tB31\tB48\tB64\tB108\tA_us\tC_us\tocr_us\tB31_us\tB48_us\tB64_us\tB108_us\tfuse_us\tbatch_us\tcache_total_us");
    for &(run, rows) in RUNS {
        let mut cache = SupportFace::default();
        let mut block = 0;
        let mut used = [0; 3];
        for (turn, &(old, key, cmd, truth, id)) in rows.iter().enumerate() {
            if alternate && key == 0 {
                continue;
            }
            let read = |prefix: &str, seq: usize| {
                let path = root.join(format!(
                    "artifacts/recordings/{run}_manual/frames/{prefix}_{seq:04}.png"
                ));
                let frame = image::open(&path)
                    .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
                    .into_rgb8();
                assert_eq!(frame.dimensions(), (1280, 720));
                frame
            };
            let early = read("tap", old);
            let late = read("tap", cmd - 1);
            let (prefix, seq) = if alternate {
                ("kf_cmd", key)
            } else {
                ("tap", cmd)
            };
            let f = read(prefix, seq);
            let begin = Instant::now();
            let t = detect.detect_support_command_cards(&f);
            let wide = labels::<5>(&f, 360, 520, 1, 257., 10.);
            let hybrid = from_fn(|i| t[i] || wide[i]);
            let run_a = |sf: &RgbImage, flags| {
                let slot = detect.detect_support_field_slot(sf);
                (
                    match_card_groups_to_slots_with_support(
                        &f,
                        &capture_field_servant_portraits(sf),
                        slot,
                        flags,
                    ),
                    slot.map_or(0, |v| v + 1),
                )
            };
            let (a, old_slot) = run_a(&early, Some(hybrid));
            let a_us = begin.elapsed().as_micros();
            let (late_a, late_slot) = run_a(&late, Some(hybrid));
            let start = Instant::now();
            let scores = colors(&late, &f);
            let c = best(&scores);
            let c_us = start.elapsed().as_micros();
            let start = Instant::now();
            let field = labels::<3>(&late, 378, 429, 2, 318., 0.);
            let support = if field.iter().filter(|&&x| x).count() == 1 {
                field.iter().position(|&x| x)
            } else {
                None
            };
            let field_us = start.elapsed().as_micros();
            let badges = labels(&f, 404, 449, 2, 257., 10.);
            let ocr_us = start.elapsed().as_micros();
            let b = [(31, 12), (48, 24), (64, 32), (108, 67)].map(|(w, h)| {
                let now = Instant::now();
                let g = groups(&f, w, h);
                (g, now.elapsed().as_micros())
            });
            let start = Instant::now();
            let fused = combine(scores, b[0].0, support, badges);
            let d = best(&fused);
            if block != id {
                used = [0; 3];
                block = id;
            }
            let deck = if id > 0 { constrained(&fused, used) } else { d };
            for slot in deck {
                used[slot] += 1;
            }
            let fuse_us = start.elapsed().as_micros();
            let start = Instant::now();
            let batch = badge_batch(&f);
            let batch_us = start.elapsed().as_micros();
            let start = Instant::now();
            let slot = support.or_else(|| detect.detect_support_field_slot(&late));
            let with_badges = |flags: [bool; 5]| {
                let expanded = from_fn(|i| (0..5).any(|j| flags[j] && b[1].0[i] == b[1].0[j]));
                best(&combine(scores, b[1].0, slot, expanded))
            };
            let cached = with_badges(cache.recognize(&f, slot, batch));
            let cache_total_us = c_us + field_us + batch_us + b[1].1 + start.elapsed().as_micros();
            let line = [
                digits(a),
                digits(late_a),
                digits(run_a(&late, None).0),
                digits(run_a(&late, Some(wide)).0),
                digits(c),
                digits(d),
                digits(deck),
                old_slot.to_string(),
                late_slot.to_string(),
                support.map_or(0, |s| s + 1).to_string(),
                mask(t),
                mask(wide),
                mask(badges),
                mask(batch),
                digits(best(&combine(scores, b[1].0, support, badges))),
                digits(with_badges(batch)),
                digits(with_badges(wide)),
                digits(cached),
            ];
            println!(
                "{run}\t{}\t{prefix}_{seq:04}\t{truth}\t{}\t{}\t{a_us}\t{c_us}\t{ocr_us}\t{}\t{fuse_us}\t{batch_us}\t{cache_total_us}",
                turn + 1,
                line.join("\t"),
                b.map(|(g, _)| digits(g)).join("\t"),
                b.map(|(_, us)| us.to_string()).join("\t")
            );
        }
    }
}
