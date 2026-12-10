# Spec: Motion- & Loading-Aware Dynamic Timeouts for Auto-Raise Cutscenes & Screen Navigation

## Goal
Replace fixed tick-count timeouts (`play_ticks: 45` in `AutoRaiseOp::step_enhance_anim` and static `max_unknown_ticks: 10` in `GotoScreenOp`) with **dynamic motion + loading + progress-driven timeouts**, and harden post-ascension reward/result banner detection (`40_ascension_final_extra_reward.png`).

## Root Cause (`logs/latest.log` `AR540`–`AR597`, `live_goto_unknown.png`)
1. On Ruler Da Vinci's 4th Ascension (`最终再临`), the unskippable cutscene + voice line + `英灵从者圣肖像进化` + `追加报酬获得（稀有魔力棱镜×1）` exceeded the fixed `play_ticks = 45` (~22s) budget (`AR542`–`AR586`).
2. When `step_enhance_anim` expired to `Idle`, the screen showed `请点击游戏界面` + `追加报酬获得` + `稀有魔力棱镜×1`. Bright glowing background caused macOS Vision OCR to read `"请点舍游戏界面"` (`击 -> 舍`), missing `is_tap_to_continue_result`, so `step_ascend` fell into `GotoScreenOp`, which counted 10 passive ticks without tapping and aborted with `goto_ASCENSION_unknown_screen`.
3. `GotoScreenOp` also lacked frame-motion / `Connecting...` awareness, risking premature `unknown_screen` aborts on slow network loads or long screen transitions.

## Prior Art
- Mirrors `fgo-scene`'s existing `MOVIE` MAD (mean absolute frame difference) cutscene detector and standard FGA/CV automation patterns: **motion or active loading resets the stagnation budget; only sustained static unrecognized frames time out.**

## Scope
- `rust/crates/fgo-scene/src/operation.rs`:
  - Add `GotoScreenOp::step_with_frame(&mut self, frame: &RgbImage, boxes: &[OcrBox], dry_run: bool, device: &mut dyn DeviceIo)` (keeping `step` backwards-compatible).
  - Track `prev_unknown_frame`, `static_unknown_ticks`, and `total_unknown_ticks` (hard ceiling `max_total_unknown = (max_unknown_ticks * 4).max(40)`).
  - When `classify_nav_screen` returns `None`: if OCR shows loading (`Connecting`/`CONNECTING`/`通信中`/`连接中`/`Now Loading`) OR full-frame mean abs diff vs previous frame `>= 2.0`, hold `static_unknown_ticks` at 0 (dynamic extension up to the safety ceiling) and report `goto_{TARGET}_loading_or_anim(...)`. Only increment `static_unknown_ticks` when the frame is genuinely static; include OCR snippet in `goto_{TARGET}_unknown_screen(...)` error message for immediate diagnosis.
- `rust/crates/fgo-scene/src/auto_raise.rs`:
  - Upgrade `EnhanceAnimState::Playing` from fixed `ticks_left: u8` to dynamic `{ stagnant_ticks: u8, max_stagnant: u8, total_ticks: u16, max_total: u16, prev_frame: Option<RgbImage> }` (default `max_stagnant = 12` ~6s static, `max_total = 180` ~90s hard safety cap).
  - While `screen.is_none()`: compare frame MAD against `prev_frame` (and check `Connecting`/`通信中`). Motion (`diff >= 2.0`) or active loading resets `stagnant_ticks = 0` so 40s+ Final Ascension cutscenes never time out; static frames still tap `(640, 360)` and increment `stagnant_ticks` until either the tap advances the frame (resetting `stagnant_ticks = 0`!) or `stagnant_ticks >= max_stagnant` (fast 6s exit on genuine hang).
  - Pass `frame` into `ensure_screen` -> `GotoScreenOp::step_with_frame`.
  - Fix leftover `"前往从者强化"` check in `step_enhance_anim` (`NavScreen::Ascension`) to accept `"前往强化从者"`.
  - Expand `is_tap_to_continue_result` with `"游戏界面"`, `"追加报酬"`, `"圣肖像进化"`, `"稀有魔力棱镜"`, `"获得纯净棱镜"`.
- Regression tests + real screenshot `artifacts/raw/auto_raise/40_ascension_final_extra_reward.png`.

## Non-Goals
- No changes to combat solver, picker filtering, or Pure Prism shop scrolling.

## Acceptance Criteria
1. 60+ ticks of changing animation frames in `EnhanceAnimState::Playing` never time out; 12 static unresponsive frames exit promptly; tapping through a static banner that changes the frame resets stagnation.
2. `40_ascension_final_extra_reward.png` is recognized by `is_tap_to_continue_result` and dismissed cleanly.
3. `GotoScreenOp::step_with_frame` survives >10 ticks of active loading / motion without failing, while genuinely static unknown frames still fail safely with OCR snippet.
4. `cargo test -p fgo-scene` (all non-preexisting suites), `cargo test -p fgo-gui`, and `cargo build --release -p fgo-gui` pass cleanly; live emulator verification dismisses the stuck Da Vinci Final Ascension reward banner cleanly.
