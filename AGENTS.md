# AGENTS.md — FGO Autoplay (Pure Rust)

> Shared engineering rules for AI coding agents (Spec-Driven + Agentic Coding). Keep this file short and actionable.

## 1. Architecture & Crate Boundaries
- `rust/crates/fgo-device`: ADB & Scrcpy transport (`127.0.0.1:5555`, 1920×1080 → 1280×720 logical coordinates).
- `rust/crates/fgo-detect`: Pure-graphic/pixel detectors (`ATTACK`, 5-card `cardstrip`, map `NEXT` icons, Break bars, enemy NP pips, skill border/interior + ready-snapshot diff).
- `rust/crates/fgo-battle`: 447 CN servants exact DB (`skill_effects.rs` as single source of truth; `servants_data.rs` delegates to it), battle solver (`turn/`), offline multi-turn simulator (`sim_env.rs`), and forward lookahead planner (`lookahead.rs`).
- `rust/crates/fgo-scene`: Explicit FSM (`fsm.rs`), single-pass Vision OCR screen classifier (`ocr_screen.rs`), `SceneRunner` (`loop_runner.rs`), Support/Formation OCR.
- `rust/crates/fgo-gui`: `eframe`/`egui` native macOS desktop UI.

## 2. Mandatory Workflow (Spec-Driven + Agentic Coding)
1. **Physics-First, Self-Learning Battle Policy & Anti-Reward-Hacking Scoring (Zero Hard Rules)**: See `docs/design/self-learning-battle-policy.md`. NEVER write servant-specific hardcoded combo/gating rules (e.g. `if id == 444`) or patch around missing simulator mechanics with ad-hoc thresholds. Always model objective FGO skill/combat primitives (data-driven from Atlas Academy JSON into `skill_effects.rs` and `BattleSimEnv`: `np_cost`/`drains_self_np`, `self_np_charge`/`party_np_charge`, `star_gain`, `cd_reduce`, `extra_up`, `card_lock`, demerits) and let the policy engine discover/learn optimal skill sequences via forward search (Beam Search / MCTS) and offline self-play. Keep scoring strictly terminal-first and lexicographic (`win_rate >> -avg_turns >> tiny skill tie-breaker`, NO servant HP-padding bonus so sacrifice/taunt-cycling and HP-cost skills are never penalized), gated by an offline `BattleSimEnv` benchmark suite.
2. **Open-Source Research First**: Before implementing any algorithm or feature change, search existing open-source solutions (e.g. `Fate-Grand-Automata/FGA`, `hgjazhgj/FGO-py`, standard CV/RL libraries) and compare trade-offs so we never reinvent a weaker wheel.
3. **Auto-Draft Spec Before Code**: The user only needs to provide a brief symptom, screenshot, or log. The agent must automatically research prior art and draft a concise Spec (`docs/specs/SPEC_TEMPLATE.md`: Goal, Prior Art, Scope/Non-Goals, Acceptance Criteria) for the user to confirm before editing files.
4. **OCR-First for Text UI**: Use macOS Vision OCR (`ocr_screen.rs` / `vision_ocr.rs`) for all text-bearing screens, modals, and cooldown digits. Keep template/pixel matching strictly for pure graphics (`ATTACK`, `cardstrip`, map icons, skill ready snapshots).
5. **Deterministic Verification Loop**: Every bug fix or vision change must include a unit test or real-screenshot regression test (`artifacts/raw/` or `logs/last_unknown.png`) and pass `cargo test --workspace`.
6. **Small Scoped Changes & 3-Strike Rollback**: One cohesive task per session and commit. If a bug fix fails 3 attempts in one session, stop, revert to the last working commit, and restart with clean root-cause analysis.
7. **Explainable Diffs**: Summarize touched modules, behavioral impact, and verification results clearly before finishing.

## 3. Build, Test & Diagnostics
```bash
cd /Users/makima/program/fgo_autoplay/rust
cargo test --workspace
cargo run --release -p fgo-gui
```
- Runtime logs: `logs/latest.log`
- Unknown-screen dumps: `logs/last_unknown.png`
- Support config: `config/support.json`
