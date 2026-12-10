# Spec: Data-Driven FGO World Model (Atlas Quest Break Bars & Traits, Full CN CE DB, Standard Buff Icon Vision)

## 1. Goal
Upgrade `fgo-battle`, `fgo-detect`, and `fgo-scene` from partial combat approximations into an objective, 100% data-driven FGO World Model (zero servant-ID or quest-specific hardcoded rules):
1. **Structured Quest World Truth**: Fix `tools/sync_quest_waves.py` to parse Atlas Academy `enemyScript.shift` chains (preventing 1 multi-bar Boss from being miscounted as 3 enemies), exporting exact per-bar Break HPs, ATK, `chargeTurn`, `class_id`, `attribute`, `traits` bitmask, and objective enemy skill capabilities / Break triggers into `data/quests/main/*.json`, then wire them into `QuestIntelBank` → `BattleVision` → `BattleSimEnv`.
2. **Full Atlas CN Craft Essence Physics DB**: Generate `rust/crates/fgo-battle/src/ce_data.rs` from `api.atlasacademy.io/export/CN/nice_equip.json` covering all ~2,000+ CN CEs (non-MLB & MLB passives: `start_np`, `np_dmg_up`, `card_up`, `crit_up`, `atk_up`, `np_gain_up`, `star_per_turn`, `pierce_invul`, `sure_hit`, `guts_hp`).
3. **Standard Atlas Buff/Debuff Visual Icon Detector**: Download official Atlas `bufficon_*.png` sprites into `data/ui_icons/buffs/` and implement alpha-masked NCC matching in `fgo-detect/src/buff_icons.rs` for enemy & ally combat status bars (Invincible, Evade, Solemn Defense, Pierce Invul, Sure Hit, Guts, Def Up/Down, Atk Up, NP Seal, Stun), wired into `SimEnemy` / `SimServant` damage & survival physics.

## 2. Prior Art & Trade-offs
- **Atlas Academy (`api.atlasacademy.io`) & Chaldea / Laplace (`chaldea-center/chaldea`)**: Standard source of truth for FGO quest phases, `enemyScript.shift` Break Bars, servant/CE/buff definitions, and standard `BuffIcons/bufficon_*.png` assets.
- **Why alpha-masked NCC on official Atlas Buff Icons instead of color heuristics**: FGO renders identical standardized status icons across all quests and resolutions (scaled cleanly to 1280×720). Alpha-masked NCC on the official icon sprites generalizes across all 10+ key battle mechanics with zero per-boss hardcoding and rejects background clutter.

## 3. Scope & Non-Goals
### In Scope
- `tools/sync_quest_waves.py` + `data/quests/main/*.json` (`shift`-aware Break Bars, `attribute`, `traits`, `atk`, `charge_turn`, objective enemy skill/break flags).
- `tools/gen_ce_db.py` + `rust/crates/fgo-battle/src/ce_data.rs` + expanded `CePassiveEffect` in `policy.rs` & `SimServant`.
- `tools/sync_buff_icons.py` + `data/ui_icons/buffs/*.png` + `rust/crates/fgo-detect/src/buff_icons.rs` + `SimEnemy` Invul/Evade/Guts/Pierce-Invul/Sure-Hit physics.
- Wiring into `QuestIntelBank`, `BattleVision`, `BattleSimEnv::from_vision`, `FrameBattleVision`, and `battle_recorder` (including `RecordedTurnState` enemy/ally observed buffs & quest-intel matching).

### Non-Goals
- No servant-specific or quest-specific hardcoded combat rules.
- No Bilibili video scraping/downloading in this spec (deferred to Step 2 after World Model verification).
- No neural network training yet (this World Model supplies accurate ground-truth environment transitions for both lookahead/MCTS and future self-play).

## 4. Acceptance Criteria
1. `data/quests/main/0301_Lostbelt_No.1.json` accurately models `3000124 雷帝君临` Phase 2 as **1 Rider enemy** (`ATTR_MAN`, `TRAIT_MALE | TRAIT_KING | TRAIT_SUPER_GIANT | TRAIT_WILD_BEAST`) with exact `bar_hps: [245005, 309229, 356803]`, `charge_turn: 5`, and `can_invul: true`.
2. `ce_passive_by_name` resolves full Atlas CN Craft Essences (both canonical CN names and common aliases, MLB & non-MLB) including `黑之圣杯`, `万华镜`, `2030年的碎片`, `起源弹` / `甜蜜水晶` (`pierce_invul`), and `空之轨迹`.
3. `SimEnemy` Invincible/Evade blocks normal damage (`0` dmg) unless bypassed by `NpEffect.pierce_invul` or CE/skill `pierce_invul` / `sure_hit` (verified by unit tests).
4. `BuffIconBank` detects real status icons on real LB1 screenshots (`kf_skill_0025.png`, `kf_skill_0051.png`) with zero false positives on clean normal enemy frames (`artifacts/raw/10_attack.png`).
5. All workspace crate tests (`fgo-battle`, `fgo-detect`, `fgo-device`, `fgo-gui`, `fgo-scene` `formation` + `quest_intel` + `battle_recorder`) and `cargo build --release -p fgo-gui` pass with 0 new warnings.
