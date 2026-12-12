//! Lazy-loaded local servant portrait bank for field servant identification.
//!
//! Reads `assets/cn/servants/*/meta.json` and the embedded class icons,
//! decoding `portrait_fgopy.png` (63px stacked ascension tiles) on demand per class.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use image::RgbImage;
use serde::Deserialize;

use crate::template::{Rect, Template, match_template};

const PORTRAIT_TILE_H: u32 = 63;
const PORTRAIT_THRESHOLD: f64 = 0.20;
const PORTRAIT_EARLY_EXIT: f64 = 0.035;

#[derive(Debug, Deserialize)]
struct ServantMeta {
    id: i32,
    #[serde(default)]
    class: i32,
}

#[derive(Debug, Clone)]
struct ServantEntry {
    id: i32,
    class_id: i32,
    portrait_paths: Vec<PathBuf>,
}

pub struct PortraitBank {
    entries: Vec<ServantEntry>,
    tile_cache: Mutex<HashMap<i32, Vec<Template>>>,
}

impl PortraitBank {
    pub fn empty() -> Self {
        Self {
            entries: Vec::new(),
            tile_cache: Mutex::new(HashMap::new()),
        }
    }

    pub fn load(assets_dir: &Path) -> Self {
        let mut by_id: HashMap<i32, ServantEntry> = HashMap::new();
        let servants_dir = assets_dir.join("servants");
        if let Ok(read_dir) = fs::read_dir(&servants_dir) {
            for entry in read_dir.flatten() {
                let dir = entry.path();
                if !dir.is_dir() {
                    continue;
                }
                let meta_path = dir.join("meta.json");
                let Ok(text) = fs::read_to_string(&meta_path) else {
                    continue;
                };
                let Ok(meta) = serde_json::from_str::<ServantMeta>(&text) else {
                    continue;
                };
                if meta.id <= 0 {
                    continue;
                }
                let portrait_path = dir.join("portrait_fgopy.png");
                if !portrait_path.is_file() {
                    continue;
                }
                by_id
                    .entry(meta.id)
                    .and_modify(|e| {
                        if e.class_id == 0 && meta.class > 0 {
                            e.class_id = meta.class;
                        }
                        if !e.portrait_paths.contains(&portrait_path) {
                            e.portrait_paths.push(portrait_path.clone());
                        }
                    })
                    .or_insert_with(|| ServantEntry {
                        id: meta.id,
                        class_id: meta.class,
                        portrait_paths: vec![portrait_path],
                    });
            }
        }

        let mut entries: Vec<ServantEntry> = by_id.into_values().collect();
        entries.sort_by_key(|e| e.id);

        Self {
            entries,
            tile_cache: Mutex::new(HashMap::new()),
        }
    }

    /// Match the field servant's class icon in slot `pos` (`0..=2`), if recognizable.
    pub fn match_field_class(&self, frame: &RgbImage, pos: usize) -> Option<i32> {
        crate::class_icon::field_class(frame, pos).map(i32::from)
    }

    /// Identify the collection ID of the field servant at slot `pos` (`0..=2`). Returns `0` on miss.
    pub fn identify_field_servant(&self, frame: &RgbImage, pos: usize) -> i32 {
        if pos >= 3 || self.entries.is_empty() {
            return 0;
        }
        let x1 = 120 + (318 * pos) as u32;
        let rect = Rect::new(x1, 421, x1 + 87, 490);

        let detected_class = self.match_field_class(frame, pos);
        let candidates: Vec<&ServantEntry> = match detected_class {
            // A missing portrait for the detected class must not admit a different class.
            Some(cid) => self.entries.iter()
                .filter(|e| e.class_id == cid || (cid == 14 && e.class_id == 15))
                .collect(),
            None => {
                // No class evidence. Keep the historical extra-class portrait fallback.
                let extras: Vec<&ServantEntry> = self
                    .entries
                    .iter()
                    .filter(|e| e.class_id == 0 || e.class_id >= 8)
                    .collect();
                if extras.is_empty() {
                    self.entries.iter().collect()
                } else {
                    extras
                }
            }
        };

        let t0 = std::time::Instant::now();
        let mut best_id = 0;
        let mut best_score = 1.0_f64;

        for entry in candidates {
            if t0.elapsed().as_millis() > 1500 {
                break;
            }
            let tiles = self.tiles_for(entry);
            for tile in &tiles {
                let hit = match_template(frame, tile, rect, PORTRAIT_THRESHOLD);
                if hit.score < best_score {
                    best_score = hit.score;
                    best_id = entry.id;
                    if best_score < PORTRAIT_EARLY_EXIT {
                        return best_id;
                    }
                }
            }
        }

        if best_score < PORTRAIT_THRESHOLD {
            best_id
        } else {
            0
        }
    }

    fn tiles_for(&self, entry: &ServantEntry) -> Vec<Template> {
        if let Ok(cache) = self.tile_cache.lock() {
            if let Some(existing) = cache.get(&entry.id) {
                return existing.clone();
            }
        }

        let mut tiles = Vec::new();
        for path in &entry.portrait_paths {
            let Ok(tmpl) = Template::load(path) else {
                continue;
            };
            tiles.extend(split_vertical_tiles(tmpl, PORTRAIT_TILE_H));
        }

        if let Ok(mut cache) = self.tile_cache.lock() {
            cache.insert(entry.id, tiles.clone());
        }
        tiles
    }
}

fn split_vertical_tiles(tmpl: Template, tile_h: u32) -> Vec<Template> {
    if tile_h == 0 || tmpl.height < tile_h * 2 || tmpl.height % tile_h != 0 {
        return vec![tmpl];
    }
    let count = (tmpl.height / tile_h) as usize;
    let row_bytes = (tmpl.width as usize) * 3;
    let tile_bytes = row_bytes * (tile_h as usize);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let start = i * tile_bytes;
        let end = start + tile_bytes;
        if end <= tmpl.rgb.len() {
            out.push(Template::from_rgb(
                format!("{}_{i}", tmpl.name),
                tmpl.width,
                tile_h,
                tmpl.rgb[start..end].to_vec(),
            ));
        }
    }
    if out.is_empty() { vec![tmpl] } else { out }
}
