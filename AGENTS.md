# AGENTS.md — FGO Autoplay (Pure Rust)

> Shared engineering rules for AI coding agents (Spec-Driven + Agentic Coding). Keep this file short and actionable.

## 1. Architecture & Crate Boundaries
- `rust/crates/fgo-device`: ADB & Scrcpy transport (`127.0.0.1:5555`, 1920×1080 → 1280×720 logical coordinates).
- `rust/crates/fgo-detect`: Pure-graphic/pixel detectors (`ATTACK`, 5-card `cardstrip`, map `NEXT` icons, Break bars, enemy NP pips, skill border/interior + ready-snapshot diff).
- `rust/crates/fgo-battle`: 447 CN servants exact DB (`skill_effects.rs`), wave-aware battle solver (`turn.rs`), offline multi-turn simulator (`sim_env.rs`).
- `rust/crates/fgo-scene`: Explicit FSM (`fsm.rs`), single-pass Vision OCR screen classifier (`ocr_screen.rs`), `SceneRunner` (`loop_runner.rs`), Support/Formation OCR.
- `rust/crates/fgo-gui`: `eframe`/`egui` native macOS desktop UI.

## 2. Mandatory Workflow (Spec-Driven + Agentic Coding)
1. **Open-Source Research First**: Before implementing any algorithm or feature change, search existing open-source solutions (e.g. `Fate-Grand-Automata/FGA`, `hgjazhgj/FGO-py`, standard CV/RL libraries) and compare trade-offs so we never reinvent a weaker wheel.
2. **Auto-Draft Spec Before Code**: The user only needs to provide a brief symptom, screenshot, or log. The agent must automatically research prior art and draft a concise Spec (`docs/specs/SPEC_TEMPLATE.md`: Goal, Prior Art, Scope/Non-Goals, Acceptance Criteria) for the user to confirm before editing files.
3. **OCR-First for Text UI**: Use macOS Vision OCR (`ocr_screen.rs` / `vision_ocr.rs`) for all text-bearing screens, modals, and cooldown digits. Keep template/pixel matching strictly for pure graphics (`ATTACK`, `cardstrip`, map icons, skill ready snapshots).
4. **Deterministic Verification Loop**: Every bug fix or vision change must include a unit test or real-screenshot regression test (`artifacts/raw/` or `logs/last_unknown.png`) and pass `cargo test --workspace`.
5. **Small Scoped Changes & 3-Strike Rollback**: One cohesive task per session and commit. If a bug fix fails 3 attempts in one session, stop, revert to the last working commit, and restart with clean root-cause analysis.
6. **Explainable Diffs**: Summarize touched modules, behavioral impact, and verification results clearly before finishing.

## 3. Build, Test & Diagnostics
```bash
cd /Users/makima/program/fgo_autoplay/rust
cargo test --workspace
cargo run --release -p fgo-gui
```
- Runtime logs: `logs/latest.log`
- Unknown-screen dumps: `logs/last_unknown.png`
- Support config: `config/support.json`
