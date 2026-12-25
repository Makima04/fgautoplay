# 戴冠战次数（`GrandDuel` + `farm_max_runs > 0`）重复刷节点

## 1. 目标与问题 (Goal)
- 现状：实机截图 [live_grand_duel_list.png](file:///Users/makima/program/fgo_autoplay/logs/live_grand_duel_list.png) 显示 `冠位钻研战 [魔术师]` 前几档均已 `-完成-`。此前 `QuestNavMode::GrandDuel` 仅支持递进开荒（遇 `VII` 已通即停止报 `grand_duel_all_cleared`），无法完成「戴冠战次数 × N 次」的重复刷本订单。
- 目标：当 `QuestNavMode::GrandDuel` 且 `farm_max_runs > 0` 时，自动重复挑战目标节点直至 `quests_completed >= farm_max_runs` 并正常结束于 `farm_runs_completed`；保留 `farm_max_runs == 0` 的原开荒行为不变。

## 2. 开源方案调研 (Prior Art)
- 沿用本仓库 `FreeFarm` 已验证的 **`连续出击`（`ocr_dialog_repeat`）+ `before_sortie` 检查点 + `read_duel_stage` 难度强核验** 机制，不引入新的状态枚举或绕过校验逻辑。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - `rust/crates/fgo-scene/src/loop_runner/apply.rs`：
    - `Screen::ApEmpty`：`FreeFarm | GrandDuel` 在 `farm_target > 0 && quests_completed >= farm_target` 时停在 `ap_limit`。
    - `Screen::Dialog` (`ocr_dialog_repeat`)：`GrandDuel` 且 `farm_target > 0` 时复用 `FreeFarm` 的 `连续出击` / 达标点 `关闭` 并返回 `farm_runs_completed`。
    - `Screen::QuestDetail` (`GrandDuel`)：
      - 当 `farm_target > 0` 且 `quests_completed >= farm_target` 时停止并返回 `farm_runs_completed`。
      - 当 `farm_target > 0` 且 `farm_quest_keyword` 含显式档位（`duel_stage` 命中 `1..=7`）时定向点击该档（已通则取 `cleared_stages[stage-1]`，未通则仅在 `target_label` 匹配该档时点击）。
      - 当 `farm_target > 0` 且未指定档位时：优先点击已解锁未通关的 `target_tap`（向 VII 推进），否则向下滚动查找并重复点击已通关的 **`VII`**（`scan.cleared_vii`），**绝不退回低档乱刷**。
      - `requested_duel_stage` 同步设置为实际目标档位，保持 `duel_challenge` 难度强校验生效。
  - `rust/crates/fgo-scene/src/loop_runner/tests/mod.rs`：补充 `GrandDuel` 重复刷 `VII`（已通不早停、`连续出击` 续刷、达标点 `关闭` 停机）、指定档位重复刷、以及 `farm_max_runs == 0` 仍保持 `grand_duel_all_cleared` 的单测。
- **不改（Non-Goals）**：
  - 不改动 `fgo-server` Schema 或发码页面（`quest` 字段已支持 `"Caster"` 与 `"冠位钻研战 [魔术师] VI"` 等描述）。
  - 不改变 `allow_apple = false` / `ApplePolicy::Stop` 默认安全体力策略。

## 4. 验收标准 (Definition of Done)
- [x] `GrandDuel` + `farm_max_runs = 3` 在 `VII` 已通场景下点击 `VII`（`requested_duel_stage = Some(7)`），不触发 `grand_duel_all_cleared`。
- [x] `ocr_dialog_repeat` 在 `1/3` 时点击 `连续出击`（并触发 `before_sortie`），在 `3/3` 时点击 `关闭` 并返回 `farm_runs_completed`。
- [x] `GrandDuel` + `farm_max_runs = 0`（开荒模式）在 `VII` 已通场景下仍返回 `grand_duel_all_cleared`。
- [x] `cargo test --workspace --locked` 全部通过且 `fgo-gpui` release 编译无警告（`fgo-scene` `385 passed; 0 failed; 8 ignored`）。

## 5. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
