# Spec: Auto-Raise Servant Selection Root-Fix (`SAK-18`)

- **Linear Issue**: `SAK-18` (`problem:root-fix`, `rc:ocr-gap`, `rc:hud-misclick`)
- **Date**: 2026-12-05

## 1. Goal
Make `AutoRaiseOp` deterministic servant selection (`从者强化` / `灵基再临` / `技能强化`) reliably select and retain any target servant — including 2-character names (`梅林`), cards carrying `卸除`, ≤10-card filtered pages without scrollbars, and `获得EXP 2倍` campaign banners — with zero misclicks on blank UI regions.

## 2. Prior Art
- **FGA / MAA**: Dedicated upscaled ROI OCR for small text labels rather than relying solely on full-frame OCR; explicit pixel scrollbar detection before scroll-to-top / swipe gestures; explicit badge filtering (`卸除` / already-selected) before candidate clicks.

## 3. Scope & Changes
1. **Zoomed 3× Saint Graph Nameplate ROI OCR (`roster_scanner.rs`)**:
   - Added `ocr_saint_graph_nameplate` (`x∈[60..330], y∈[618..652]`, 3× CatmullRom + 20px black padding) and `verify_selected_saint_graph_with_frame`.
   - Fast-paths on full-frame `Some(true)` or class contradiction; otherwise verifies via zoomed nameplate ROI (6/6 live Scrcpy Merlin frames `score=1.00`, eliminating full-frame `18px < 21.6px` `'梅林' -> '鸩林'` flicker).
2. **Per-Screen Verified Servant Anti-Flicker Guard (`auto_raise.rs`)**:
   - Added `verified_screen_servant: Option<(NavScreen, i32)>` on `AutoRaiseOp` so a momentary unreadable frame on an already-verified loaded slot does not bounce back into `SelectServant`.
3. **Explicit `卸除` Filtering & Empty-Slot Reopen Safety (`roster_scanner.rs`, `auto_raise.rs`)**:
   - Added `picker5_slot_has_deselect`; `rank_picker5_candidates` skips any card displaying `卸除`, preventing accidental deselection.
   - `step_select_servant` checks `is_enhance_servant_selected(boxes)` before waiting/reopening during `awaiting_verify`, routing empty slots to `ENHANCE_EMPTY_CARD_POS (190, 380)` instead of nonexistent `(248, 45)`.
4. **Pixel Scrollbar State & Frame-Diff Stagnation Guard (`roster_scanner.rs`, `auto_raise.rs`)**:
   - Added `picker5_scrollbar_state` (`x∈[1003..1019], y∈[195..695]`) and `picker5_grid_diff`.
   - Skips `picker_scroll_top` `(1011, 215)` when scrollbar is `Absent` or already `at_top`; skips `scroll_filtered_picker` swipe when scrollbar is `Absent`, `at_bottom`, or grid diff `< 4.0`.
5. **Overlay-Free Eye/Brow Face Band (`roster_scanner.rs`)**:
   - Restricted upper-face matching to `UPPER_FACE_CORE_DY=10, UPPER_FACE_CORE_H=24` (`card dy∈[36..60]`), avoiding both `等级xx/xx` (top) and `获得EXP 2倍` (bottom). Improves Castoria `#284` from `0.509 (rank #2)` to `0.022 (rank #1)` and Merlin `#150` from `0.566` to `0.115`.

## 4. Non-Goals
- No changes to battle policy (`fgo-battle`) or Support selection (`support.rs`).
- No external asset downloads for the 23 missing `config/dex_faces/*.png` entries.

## 5. Acceptance Criteria
- Archived real screenshots `35_merlin_selected_scrcpy_flicker.png` and `36_picker_5star_caster_9cards.png` pass regression tests in `roster_scanner::tests` and `auto_raise::tests`.
- Zero taps on `(1011, 215)` without scrollbar, zero taps on `(248, 45)` on empty slots, zero taps on `卸除` cards, zero swipes on ≤10-card grids.
- `fgo-scene`, `fgo-device`, and `fgo-gui` test suites pass cleanly.
