# Spec: 实机最低乱数保底、BattleSimEnv 校准对齐与束搜索 6-Seed 决赛防早剪根治

- **日期**：2026-12-07
- **关联议题**：Linear `fgo_autoplay` (`problem:root-fix`, `rc:fixed-threshold`, `rc:battle-vision`)
- **触发症状**：最近真机日志 [logs/latest.log](../../logs/latest.log)（`L104000–L109591`）中，尾面 `100%/1.0T` 预测失手率达 **52%（13/25 次）**，多次出现手里亮着梅林红放 / 所长 3 技能却提前早停导致残血多打 1 回合（如 `L109485` 残 11,359 HP、`L108576` 残 51,380 HP），以及 3/3 尾面满 8 技能却因 `fast_k=2` 过早剪枝选出 `SaveAll [100%/2.2T]`（如 `L109436`）。

---

## 1. 目标（Goal）

在严格遵守 **Zero Hard Rules & 严格字典序终局评分**（`AGENTS.md §2.1`）的前提下，从根因消除“模拟器虚高乐观导致的早停漏放技能”与“2-seed 预筛把 6-seed 真正更快的技能组合提前淘汰”两类结构性偏差：

1. **实机启用最低乱数斩杀校验**：`SceneRunner` 的 `LookaheadPolicy` 默认开启 `.with_verify_min_roll(true)`（`0.90×` 乱数底线），确保标称 `100%/1.0T` 的斩杀不会因真机 `0.90×–0.99×` 低乱数残血。
2. **校准分母对齐 `BattleSimEnv` 并清理污染缓存**：
   - 将 `TurnPlanSummary` 扩展 `BattleSimEnv` 在 `DamageRollMode::Expected`（`1.00×`）下的真实预期伤害与逐 Hit NP 回收预测（`sim_expected_raw_dmg`、`sim_expected_eff_dmg`、`sim_expected_np_refund`），实机 `dmg_check` / `update_calibration_from_last_turn` 优先对标 `BattleSimEnv` 1.00× 预测，消除旧版 `card_eval` 缺机制 + 漏除 `MIN_ROLL = 0.90` 造成的持续 `+11%~+75%` 膨胀正反馈。
   - 为 `BattleCalibration` 增加 `schema_version`（当前为 `2`），自动作废物理引擎升级前旧缓存（如 `#444: 1.62x`、`#418: 1.75x`），并重置 `config/battle_calibration.json` 归 `1.0`。
3. **修复束搜索 2-seed 预筛过早丢弃“同回合高进度”决赛候选与多 Buff 叠加剪枝**：
   - 在 `search_atomic_skill_plan` 中将 `W_TURN0` 从 `1` 提升至 `2`，保留多技能叠加增伤路线进入深层；
   - 在 `fast_k = 2` 预筛阶段，除了 `eval.score > parent.eval.score` 的绝对优势路径外，额外保留最多 2 条与 `SaveAll` 同 `(win_rate, avg_turns)` 但 Turn-0 实质伤害进度显著领先（`wave_advanced` 或 `progress >= probe0.progress + 0.08`）的候选进入完整 **6-seed 终局复核**；
   - 终局排序保持 100% 严格字典序 `win_rate >> -avg_turns >> -skills_cast`（绝不引入反奖励黑客权重）：若 `SaveAll` 在 6-seed 上确实稳过（如低血面），依然零浪费选 `SaveAll`；若 `SaveAll` 在 6-seed 上掉成 `2.2T` 而开技能稳过 `2.0T`（如 `L109436`），6-seed 复核自然选出更快的技能线。

---

## 2. 先例调研（Prior Art）

- **Chaldea Laplace 模拟器**：所有周回稳定性校验均固定使用 `random = 900`（`0.90×` 最低乱数）作为斩杀下界，避免 1.00× 均值下 50% 概率翻车。
- **确定性采样 + 多阶段验证（Common Random Numbers, CRN）**：在多臂/束搜索里，2-seed 廉价初筛只能过滤明显劣解；对于初筛打平但中间进度差异显著的臂，必须送入全量种子（6-seed）复核，否则 tie-breaker 惩罚会在低样本方差下制造系统性漏选（即 `L109436` 中 `SaveAll` 2-seed 侥幸 `2.0T` 淘汰一切对手、6-seed 暴露 `2.2T` 却已无人可换）。

---

## 3. 范围与非目标（Scope & Non-Goals）

### Scope
- `rust/crates/fgo-battle/src/policy.rs`：`TurnPlanSummary` 新增 `sim_expected_raw_dmg` / `sim_expected_eff_dmg` / `sim_expected_np_refund`。
- `rust/crates/fgo-battle/src/calibration.rs`：新增 `schema_version = 2`，旧版无版本号 JSON 自动归零重置，不静默污染新物理引擎。
- `rust/crates/fgo-battle/src/lookahead/mod.rs`：`select_cards` 对选中手牌做一次 `BattleSimEnv::Expected` 精确预测写入 `TurnPlanSummary`；`search_atomic_skill_plan` 提升 `W_TURN0 = 2` 并将同回合高进度候选送入 6-seed 终局复核。
- `rust/crates/fgo-scene/src/loop_runner/{mod.rs,battle_exec.rs}`：实机 `LookaheadPolicy` 启用 `.with_verify_min_roll(true)`；校准更新统一对标 `sim_expected_*`（旧版回退路径也修正 `/ 0.90` 对齐）。
- `config/battle_calibration.json`：重置为 `schema_version: 2` 的干净初始状态。

### Non-Goals
- 不引入任何“尾面强制全放技能”或从者特判规则。
- `L109184` 日志已核实为增援/敌方替换（`15,958` 击杀后 `金属南瓜骑士 125,372` 出场）而非血条截断，本次不改血条 OCR。

---

## 4. 验收标准（Acceptance Criteria）

1. **单测 1（复现 `L109485`）**：实机配置（`verify_min_roll = true`）下，145k Boss 在 1.0× 刚好够杀但 0.90× 残血的场景必须自动多开可用增伤技能保证 0.90× 1T 必杀。
2. **单测 2（复现 `L109436` 6-seed 决赛不漏选）**：当 `SaveAll` 在前 2 个种子侥幸 `2.0T`、但在 6 个种子上掉至 `> 2.0T` 时，束搜索必须将 Turn-0 实质推进候选送入 6-seed 复核并选出稳过 `2.0T` 的技能组合；同时所有既有防浪费测试（`wave1_avoids_seven_skill_dump`、`healthy_one_turn_clear`、`low_hp_wave_prunes`）继续 100% 通过。
3. **单测 3（校准对齐与旧版自动重置）**：加载无 `schema_version` 的旧版 `battle_calibration.json` 自动重置为 `1.0`，新 `schema_version: 2` 正常读写；`LookaheadPolicy::select_cards` 产出的 `TurnPlanSummary` 带精确 1.00× `sim_expected_raw_dmg` / `sim_expected_eff_dmg` / `sim_expected_np_refund`。
4. `cargo test -p fgo-battle`、`cargo test -p fgo-scene battle_recorder::`、`cargo test -p fgo-scene calibration` 与 `cargo build --release -p fgo-gui` 全部通过且无新增编译警告。
