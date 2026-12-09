//! Asynchronous on-demand PNG texture cache for official FGO game icons:
//! - Class icons    (`data/ui_icons/classes/<key>.png`)
//! - Servant faces  (`data/ui_icons/servants/<collectionNo>.png`)
//! - Material icons (`data/ui_icons/materials/<itemId>.png`)
//!
//! Decodes images on a background worker thread so the `egui` UI thread never stalls,
//! while falling back gracefully to vector glyphs/medallions if any asset is absent.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;

use eframe::egui::{self, ColorImage, TextureHandle, TextureId, TextureOptions};

use crate::class_icons::ClassFilter;

struct DecodeReq {
    key: String,
    candidates: Vec<PathBuf>,
}

struct DecodeResp {
    key: String,
    image: Option<ColorImage>,
}

pub(crate) struct IconStore {
    project_root: PathBuf,
    textures: HashMap<String, Option<TextureHandle>>,
    pending: HashSet<String>,
    tx: mpsc::Sender<DecodeReq>,
    rx: mpsc::Receiver<DecodeResp>,
}

impl IconStore {
    pub(crate) fn new(project_root: &Path) -> Self {
        let (req_tx, req_rx) = mpsc::channel::<DecodeReq>();
        let (resp_tx, resp_rx) = mpsc::channel::<DecodeResp>();

        thread::spawn(move || {
            while let Ok(req) = req_rx.recv() {
                let image = req
                    .candidates
                    .iter()
                    .find_map(|path| decode_png_to_color_image(path));
                let _ = resp_tx.send(DecodeResp { key: req.key, image });
            }
        });

        Self {
            project_root: project_root.to_path_buf(),
            textures: HashMap::new(),
            pending: HashSet::new(),
            tx: req_tx,
            rx: resp_rx,
        }
    }

    /// Drain newly decoded icons (bounded per frame) and upload them to the GPU atlas.
    pub(crate) fn poll(&mut self, ctx: &egui::Context) {
        let mut uploaded = 0usize;
        while uploaded < 32 {
            let Ok(resp) = self.rx.try_recv() else {
                break;
            };
            self.pending.remove(&resp.key);
            let handle = resp.image.map(|img| {
                ctx.load_texture(resp.key.clone(), img, TextureOptions::LINEAR)
            });
            self.textures.insert(resp.key, handle);
            uploaded += 1;
        }
        if uploaded > 0 || !self.pending.is_empty() {
            ctx.request_repaint();
        }
    }

    pub(crate) fn is_loading(&self) -> bool {
        !self.pending.is_empty()
    }

    fn request_or_get(&mut self, key: String, candidates: Vec<PathBuf>) -> Option<TextureId> {
        if let Some(entry) = self.textures.get(&key) {
            return entry.as_ref().map(|h| h.id());
        }
        if !self.pending.contains(&key) {
            if !candidates.iter().any(|p| p.is_file()) {
                self.textures.insert(key, None);
                return None;
            }
            self.pending.insert(key.clone());
            let _ = self.tx.send(DecodeReq { key, candidates });
        }
        None
    }

    /// Official FGO gold class icon for one of the 9 filter buckets (`all`, `saber`, ..., `extra`).
    pub(crate) fn class_filter_icon(&mut self, cls: ClassFilter) -> Option<TextureId> {
        let stem = class_filter_stem(cls);
        let key = format!("cls:{stem}");
        let path = self.ui_icons_root().join("classes").join(format!("{stem}.png"));
        self.request_or_get(key, vec![path])
    }

    /// Official FGO gold class icon for an exact Atlas `class_name` (e.g. `shielder`, `pretender`, `caster`).
    pub(crate) fn servant_class_icon(&mut self, class_name: &str) -> Option<TextureId> {
        let trimmed = class_name.trim();
        let fallback_stem = class_filter_stem(ClassFilter::from_class_name(trimmed));
        let key = if trimmed.is_empty() {
            format!("cls:{fallback_stem}")
        } else {
            format!("cls:{trimmed}")
        };
        let classes_dir = self.ui_icons_root().join("classes");
        let mut candidates = Vec::new();
        if !trimmed.is_empty() {
            candidates.push(classes_dir.join(format!("{trimmed}.png")));
        }
        candidates.push(classes_dir.join(format!("{fallback_stem}.png")));
        self.request_or_get(key, candidates)
    }

    /// Official FGO 128×128 servant face icon by `collectionNo`.
    pub(crate) fn servant_face_icon(&mut self, collection_no: i32) -> Option<TextureId> {
        let key = format!("svt:{collection_no}");
        let candidates = servant_icon_candidates(&self.project_root, collection_no);
        self.request_or_get(key, candidates)
    }

    /// Official FGO transparent material item icon by Atlas `item_id`.
    pub(crate) fn material_icon(&mut self, item_id: i32) -> Option<TextureId> {
        let key = format!("mat:{item_id}");
        let path = self
            .ui_icons_root()
            .join("materials")
            .join(format!("{item_id}.png"));
        self.request_or_get(key, vec![path])
    }

    fn ui_icons_root(&self) -> PathBuf {
        self.project_root.join("data").join("ui_icons")
    }
}

pub(crate) const fn class_filter_stem(cls: ClassFilter) -> &'static str {
    match cls {
        ClassFilter::All => "all",
        ClassFilter::Saber => "saber",
        ClassFilter::Archer => "archer",
        ClassFilter::Lancer => "lancer",
        ClassFilter::Rider => "rider",
        ClassFilter::Caster => "caster",
        ClassFilter::Assassin => "assassin",
        ClassFilter::Berserker => "berserker",
        ClassFilter::Extra => "extra",
    }
}

pub(crate) fn servant_icon_candidates(project_root: &Path, collection_no: i32) -> Vec<PathBuf> {
    vec![
        project_root
            .join("data")
            .join("ui_icons")
            .join("servants")
            .join(format!("{collection_no}.png")),
        project_root
            .join("assets")
            .join("cn")
            .join("servants")
            .join(collection_no.to_string())
            .join("face_atlas_asc0.png"),
    ]
}

fn decode_png_to_color_image(path: &Path) -> Option<ColorImage> {
    let img = image::open(path).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return None;
    }
    Some(ColorImage::from_rgba_unmultiplied(
        [w as usize, h as usize],
        img.as_raw(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class_filter_stems_cover_all_nine_tabs() {
        let stems: Vec<&str> = ClassFilter::ALL
            .iter()
            .map(|&c| class_filter_stem(c))
            .collect();
        assert_eq!(
            stems,
            vec![
                "all",
                "saber",
                "archer",
                "lancer",
                "rider",
                "caster",
                "assassin",
                "berserker",
                "extra"
            ]
        );
    }

    #[test]
    fn servant_candidates_prefer_ui_icons_then_atlas_face() {
        let root = Path::new("/tmp/fgo_demo");
        let cands = servant_icon_candidates(root, 284);
        assert_eq!(cands.len(), 2);
        assert!(cands[0].ends_with("data/ui_icons/servants/284.png"));
        assert!(cands[1].ends_with("assets/cn/servants/284/face_atlas_asc0.png"));
    }
}
