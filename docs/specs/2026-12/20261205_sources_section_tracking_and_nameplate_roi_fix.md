# Spec: Pure Prism Source-Jump Cross-Frame Section Tracking & Saint Graph Nameplate ROI Root-Fix

## Goal
1. Make `主要获取来源 -> 通过「纯净棱镜兑换」获得` direct shop teleport reliable across **all material rarities (1★ bronze / 2★ silver / 3★ gold)** and **any number of open Daily/Free Quests** placed above the Pure Prism card, without ever tapping a sufficient material's Pure Prism entry.
2. Eliminate false `reopen_picker_wrong_candidate` rejections and momentary `开始自动选人` bounces on short 2-character servant names (e.g. `#150 梅林`) under scrcpy H.264 compression, slight blur, or post-transition frames.

## Root Cause (Live Device & Artifact Evidence)
1. **Skipped Pure Prism source entry (`logs/latest.log` `AR052`–`AR071`, `术之魔石x35`)**:
   - In FGO's `主要获取来源` modal, each material renders its left icon (`所需/持有`) **only beside its first source card** (`10_material_sources_modal.png`, `31_sources_scrolled.png`). When open Daily Training Grounds (`术之修炼场 极/超/上/中级`) or open Free Quests appear above `通过「纯净棱镜兑换」获得`, scrolling down to the Pure Prism card pushes the left icon off the top of the viewport. `find_missing_pure_prism_source_tap` statelessly required an aligned left icon (`cy-30..cy+165`), so it skipped the Pure Prism card on every frame.
   - Its ribbon locator scanned strictly for 3★ gold yellow pixels (`r>=185 && g>=150 && b<=95`), yielding `0 px/row` on 2★ silver (`术之魔石`, `33_red_gem_false_shortage.png`, `RGB ≈ [176,176,176]`) and 1★ bronze (`辉石` / bronze mats) icons.
2. **Repeated Merlin re-selection after restock (`logs/latest.log` `AR028`, `AR050`, `AR172`–`AR232`)**:
   - `ocr_saint_graph_nameplate` cropped `[60..330, 618..652]` with `pad=20`, clipping the bottom of `Caster`, the golden diamond emblem, and top strokes of `攻击力`/`生命值`. On `35_merlin_selected_scrcpy_flicker.png` under JPEG q90/q75/blur, Vision OCR returned `[]`, falling back to full-frame `"鸩林"(0.30)`.
   - `match_saint_graph_name_and_class` ignored OCR box confidence and demanded `common >= 2`, turning a 1-char low-confidence misread on a 2-char name into a hard `Some(false)` ("definitely wrong servant").
   - `step_select_servant` immediately rejected & blacklisted the slot on a single `Some(false)` tick—even for a `dist=0.115` face match—without a 1-frame confirmation or logging the observed text.

## Prior Art
- Open-source FGO bots (`Fate-Grand-Automata`, `FGO-py`) focus on battle/lottery automation and do not implement FGO CN Pure Prism direct source-jump.
- Standard UI automation patterns for scrollable sectioned lists track active **Section Header state across scroll frames (header carry-over)** instead of assuming header and child card always share a row.
- Standard video-stream OCR verification pairs a **noise-free single-line padded ROI** (`[60..330, 622..643]`, 3× upscale, `pad=48` — 9/9 exact hits across real screenshots & compressed/blurred Merlin variants) with **confidence-gated uncertainty (`None`)** and **2-frame confirmation** before blacklisting strong visual matches.

## Scope
- `rust/crates/fgo-scene/src/roster_scanner.rs`:
  - Upgrade `ocr_saint_graph_nameplate` to crop `[60..330, 622..643]` (21px single name line, excluding `Caster` and bottom emblem/stats) with 3× `CatmullRom` upscale + `48px` black border padding, returning `(text, min_score)`.
  - Update `match_saint_graph_name_and_class` / `verify_selected_saint_graph_with_frame` to return `None` (uncertain / wait) instead of `Some(false)` when a short (≤3 char) observation has low OCR confidence (`< 0.55`) or partial char overlap with a target alias (e.g. `"鸩林"(0.30)` / `"海林"(0.30)` vs `"梅林"`), preserving hard `Some(false)` for clear class contradictions and confident other-servant names.
  - Add helper `describe_selected_saint_graph` for diagnostic logging on mismatch/unreadable frames.
- `rust/crates/fgo-scene/src/auto_raise.rs`:
  - Track `SelectServantState::last_pick_dist` and `verify_mismatch_ticks`; require 2 consecutive `Some(false)` frames before blacklisting a strong visual match (`dist < 0.25`) and log observed Saint Graph text (`obs=...`).
  - Generalize `主要获取来源` left-column section header detection to support **gold (3★), silver (2★), and bronze (1★)** bottom `道具` ribbons plus OCR `所需`/`持有` fallback (`own < need` or red `所需` strip).
  - Track cross-frame `source_jump_active_section_shortage: Option<bool>` and single-slot/all-shortage fast-flag `source_jump_all_shortage: bool` across `scroll_sources_modal` steps; tighten swipe amplitude (`500 -> 260`, 240px) and raise max scrolls from 8 to 12 (with `reached_bottom` early exit).
  - Add real-screenshot and multi-frame regression tests in `roster_scanner::tests` and `auto_raise::tests`.

## Non-Goals
- No changes to battle AI, Pure Prism shop scrolling/purchasing, or live emulator state.

## Acceptance Criteria
1. `ocr_saint_graph_nameplate` + `verify_selected_saint_graph_with_frame` achieves 100% pass (no false `Some(false)`) on all archived enhancement screenshots (`03`, `07`, `08`, `13`, `14`, `15`, `26`, `33`, `35`) and compressed/blurred Merlin frames; low-confidence `"鸩林"(0.30)` / `"海林"(0.30)` returns `None`, while real wrong servants (e.g. `阿尔托莉雅·卡斯特`, `诸葛孔明`, `莎乐美`) still return `Some(false)`.
2. `AutoRaiseOp` `SelectServant` confirms strong matches (`dist < 0.25`) across a transient single-frame `Some(false)` without blacklisting the slot, and still rejects genuinely wrong servants.
3. `find_missing_pure_prism_source_tap` + stateful `step_buy_pure_prism` rejects `30_sources_initial.png` (sufficient `真理之卵`), hits `32_sources_shortage_prism.png` (missing `晓光炉心`), hits a scrolled-out silver/bronze/gold shortage section whose Pure Prism card has an empty left column, and skips a scrolled-out sufficient section whose Pure Prism card has an empty left column.
4. `cargo test -p fgo-scene auto_raise`, `cargo test -p fgo-scene roster_scanner`, and `cargo build --release -p fgo-gui` pass cleanly.
