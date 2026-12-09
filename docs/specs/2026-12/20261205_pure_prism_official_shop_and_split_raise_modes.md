# Spec: Official CN Pure Prism Shop Sync & Decoupled Level/Skill Auto-Raise Modes

- **Date**: 2026-12-05

## 1. Goal
1. Replace hand-guessed Pure Prism buyability rules in `tools/gen_enhance_db.py` with the official FGO CN `nice_shop.json` Pure Prism shop table (all 97 buyable items including Skill Gems `辉/魔/秘石` and Pieces/Monuments `银棋/金像`).
2. Decouple Servant Level-Up/Ascension (`raise_level`) from Skill Enhancement (`raise_skills`) across `AutoRaiseConfig`, `AutoRaiseOp`, recipe preview calculations, and the desktop GUI.

## 2. Prior Art
- Official Atlas Academy CN shop export (`https://api.atlasacademy.io/export/CN/nice_shop.json`, filtering `cost.item.id == 46` for Pure Prism).
- Modular stage toggles (FGA / MAA style) allowing direct entry to Skill Enhancement or Level-Up without traversing unneeded menus.

## 3. Scope & Changes
- **`tools/gen_enhance_db.py` & `data/enhance_materials_cn.json`**:
  - Downloads and caches `tools/.cache/nice_shop_cn.json` and extracts all 97 `cost.item.id == 46` items with exact prices (`辉石=1`, `魔石=2`, `秘石=3`, `银棋=1`, `金像=2`, standard mats `1/2/3`; only 48 welfare-exclusive ascension items remain non-buyable).
- **`rust/crates/fgo-scene/src/auto_raise.rs`**:
  - Added `raise_level: bool` and `raise_skills: bool` (default `true` for backward compatibility) to `AutoRaiseConfig`, plus `initial_stage()`, `mode_label()`, and `sanitize()` guard preventing both from being disabled simultaneously.
  - Added `EnhanceDb::preview_queue_requirements_scoped(targets, include_level, include_skills)`.
  - Updated `AutoRaiseOp::new`, `complete_current_servant`, `step_level_up`, and `step_upgrade_skills` to start directly in `UpgradeSkills` when `raise_level == false` and complete immediately after level cap when `raise_skills == false`.
- **`rust/crates/fgo-gui/src/auto_raise_tab.rs`, `main.rs`, `worker.rs`**:
  - Added 3-mode selector (`完整养成` / `仅升等级` / `仅升技能`) inside「强化目标与白方块护栏」, disabling/dimming inactive controls, updating tarot nameplate subtitles, sidebar badge, stage progression strip, startup log, and scoped「炼金配方表」material & QP previews.

## 4. Acceptance Criteria
- `cargo test -p fgo-scene auto_raise` passes including `official_cn_db_marks_gems_and_pieces_buyable_and_filters_scoped_preview` and `decoupled_raise_level_and_raise_skills_modes_skip_disabled_stages`.
- `cargo test -p fgo-gui` and `cargo build --release -p fgo-gui` pass cleanly.
